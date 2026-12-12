# PostgreSQL에서 SQLite로 게임 상태 이관

Rust 서버는 한 호스트의 로컬 SQLite 파일을 단일 프로세스가 소유합니다. 파일 잠금, WAL, `synchronous=FULL`, 외래 키와 직렬화된 쓰기는 `iris-shared-sqlitedb`가 담당합니다. PostgreSQL은 원본을 내보내거나 리허설할 때만 필요합니다.

## 먼저 리허설하기

```sh
make migration
cargo test --locked --test postgres_import
cargo test --locked --lib imported_game
```

`scripts/sqlite/rehearse.sh`는 다이제스트가 지정된 PostgreSQL 19 이미지를 루트리스 Podman으로 실행합니다. 컨테이너에는 네트워크와 호스트 데이터 볼륨이 없고 임시 데이터 디렉터리와 Unix 소켓만 사용합니다. `tests/fixtures/postgres.sql`은 합성 데이터입니다. `postgres19_released.jsonl`은 이전 릴리스의 35개 마이그레이션을 적용해 얻은 합성 스냅샷입니다. CI는 `postgres_baseline.sql` 기준선을 새로 구성하고 원장 외의 데이터가 같은지 비교한 뒤 두 경우를 모두 가져옵니다.

## 전환 순서

아래는 별도 승인된 작업 창에서 사용할 예시입니다. 원본을 백업하고 복원 가능성을 먼저 점검하십시오. 명령의 `PGSERVICE`는 승인된 원본의 읽기 전용 접속 설정, `PGDATABASE`는 기대하는 실제 데이터베이스 이름입니다. 인증 정보는 명령행에 전달하지 않습니다.

1. 수신을 멈추고 기존 대기열·응답과 처리 중인 요청을 정산한 뒤 모든 쓰기 프로세스를 중단합니다. 시퀀스는 읽기 스냅샷과 독립적으로 진행할 수 있습니다. 전환 중 양쪽 서버를 함께 실행하지 마십시오.
2. 원본 서버에서 읽기 전용 반복 읽기 트랜잭션으로 내보냅니다. 출력에는 채팅 내용과 게임 정답 등이 포함됩니다. 접근 권한을 제한하고 Git·로그·지원 요청에 첨부하지 마십시오.
3. 비어 있는 새 경로를 지정합니다. 원본 이름, 테이블·열 목록, 행 수, 각 행의 SHA-256, 원장, 시퀀스, 외래 키, 진행 중인 게임과 대기열 형식이 맞아야 출처가 기록됩니다. SHA-256은 파일 손상 검사이며 발신자 인증을 제공하지 않습니다.
4. 출력한 테이블별 건수를 원본과 대조하고, 재개할 게임·스레드·전적·남은 답장 조각을 검토합니다. 검증이 끝난 뒤에만 수신을 새 서버로 전환합니다.

```sh
set -eu
umask 077
mkdir -p private
snapshot="$(mktemp "$PWD/private/export.XXXXXXXX")"
psql -X -qAt -v ON_ERROR_STOP=1 --dbname="$PGDATABASE" \
  --file=scripts/sqlite/export.sql >"$snapshot"
cargo run --release --locked --bin twentyq-state -- \
  import-postgres "$PGDATABASE" "$snapshot" "$PWD/state/imported.db"
cargo run --release --locked --bin twentyq-state -- check "$PWD/state/imported.db"
```

원본 28개 테이블 중 25개를 옮깁니다. 프로세스에 종속된 `game_pending_queue_guards`, `game_processing_locks`, `game_runtime_locks`는 다시 만듭니다. 이미 실행된 원장 35개 또는 `0036_twentyq_baseline.sql` 한 개만 허용합니다. 과거 원장은 `postgres_migrations`에 별도로 보관합니다. SQLite 마이그레이션과 혼합하거나 원본에 기준선을 다시 적용하지 않습니다.

일반 시각은 밀리초로 내리고 만료·재시도·임대 시각은 올립니다. 원장 시각은 원래 정밀도를 보존합니다. 같은 밀리초에서 대기열 순서가 역전되면 중단합니다. 사용자 ID와 등록 시각은 이전 서버의 DB 열에서 읽습니다. 미정산 수신 행과 작업 중이던 대기열 행은 임대가 만료돼도 거부합니다. 일치하는 인계 표식이 있는 다음 질문만 재개합니다. 불확실한 발송은 같은 요청 ID로만 처리하며 재시도 한도가 지나면 검토 상태에 둡니다.

## 실패와 복구

이관 실패 시 데이터 트랜잭션을 롤백합니다. 초기 스키마가 만들어진 파일은 남을 수 있으며, 출처가 없으면 서버는 열지 않습니다. 원본은 그대로 보존하고 원인을 해결한 뒤 새 경로에 다시 가져오십시오. 새 쓰기가 시작되기 전에는 기존 서버로 복귀할 수 있습니다. 전환 뒤 SQLite에 기록된 내용은 자동으로 PostgreSQL에 돌아가지 않습니다. 새 쓰기가 발생하면 먼저 수신을 중단하고 변경분을 대조해야 합니다.

실행 중인 DB는 SQLite 백업 API로 일관된 백업을 만들거나 프로세스를 정상 종료한 후 보존하십시오. 열린 WAL 파일을 누락한 단순 복사는 최근 커밋을 잃을 수 있습니다. 운영 데이터 이관과 구 서버 재기동은 CI에서 실행하지 않습니다.
