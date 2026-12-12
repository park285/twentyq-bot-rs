# TwentyQ

Iris에서 한국어 스무고개를 진행하는 Rust 봇입니다. 방과 스레드마다 게임을 분리하고 전적은 방 단위로 합칩니다. 실행 상태는 로컬 SQLite에 저장합니다. 속성 질문과 정답 판정에는 Gemini Decisions를, 힌트와 주제 후보 생성에는 Vertex AI를 사용합니다.

[![CI](https://github.com/park285/twentyq-bot-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/park285/twentyq-bot-rs/actions/workflows/ci.yml)

## 로컬에서 확인하기

Linux에서 `rust-toolchain.toml`이 지정한 Rust 1.100.1을 사용합니다. 아래 명령은 Google이나 Iris에 요청을 보내지 않습니다. 처음 빌드할 때는 공개 크레이트를 내려받습니다.

```sh
rustup toolchain install
cargo test --locked --all-targets
STACK_WORKER_PROFILE_FILE="$PWD/tests/fixtures/worker-profile.json" \
  cargo run --locked --bin twentyq -- --check-worker-profile
umask 077
cargo run --locked --bin twentyq-state -- fresh "$PWD/state/game.db"
cargo run --locked --bin twentyq-state -- check "$PWD/state/game.db"
```

`fresh`는 새 파일에만 실행합니다. 기존 게임을 이어 갈 때는 [PostgreSQL 이관 절차](RUST_MIGRATION.md)를 먼저 읽으십시오. `check`는 상태의 출처와 스키마를 확인하며 열 때 필요한 SQLite 마이그레이션을 적용합니다. 이미 실행 중인 프로세스가 소유한 파일은 열 수 없습니다.

## 게임 진행

기본 명령 접두사는 `/20q`입니다. `TWENTYQ_COMMAND_PREFIX=/스자`를 지정하면 한국어 도움말 이미지도 사용할 수 있습니다. 일반 채팅에서 시작하면 Iris의 `chatLogId`로 스레드를 만듭니다. 참여자는 해당 스레드에서 계속 질문합니다.

| 입력 예 | 처리 |
|---|---|
| `/20q` | 명령어 안내 |
| `/20q 시작 생물` | 새 게임을 시작하거나 기존 게임으로 복귀 |
| `/20q 물에서 사나요?` | 예, 아마도 예, 아마도 아니오, 아니오 중 하나로 판정 |
| `/20q if 살아 있나요, 날 수 있나요, 알을 낳나요` | 첫 답이 긍정이면 남은 질문을 순서대로 처리 |
| `/20q 정답 고양이` | 정답 시도. 오답과 근접 판정에는 30초 대기 시간 적용 |
| `/20q 힌트`, `/20q 현황` | 힌트 한 번 생성, 질문 기록과 현황 조회 |
| `/20q 포기`, `/20q 동의` | 투표 개시 시점의 참가자 중 최대 세 명이 동의하면 종료 |
| `/20q 전적`, `/20q 전적 룸 일간` | 개인 또는 방 전적 조회 |
| `/20q 모델` | 모델과 전송 방식 조회 |

생물·음식·사물·장소·개념·영화·사자성어/속담의 7개 분류를 제공합니다. 분류를 생략하면 영화는 제외합니다. 판정 근거가 부족하거나 외부 확인이 필요한 경우에는 점수와 정답 대기 시간을 바꾸지 않습니다. [판정 설계와 한국어 평가 방법](docs/decisions.md)에서 임계값을 정하는 절차를 확인하십시오.

## 서버 실행

서버는 `cargo run --release --locked --bin twentyq -- --serve`로 명시적으로 실행합니다. 서버를 실제 Iris와 연결하면 메시지가 전송되고 Google 사용료가 발생할 수 있습니다. 테스트에는 로컬 모의 서버, 임시 인증서와 합성 데이터만 사용합니다.

| 설정 | 의미 |
|---|---|
| `TWENTYQ_SQLITE_PATH` | 초기화된 DB 파일의 절대 경로. 로컬 디스크의 서비스 전용 디렉터리 사용 |
| `STACK_WORKER_PROFILE_FILE` | [프로필 예시](tests/fixtures/worker-profile.json)와 같은 포맷의 파일. `--check-worker-profile`로 확인 |
| `TWENTYQ_H3_CERT_FILE`, `TWENTYQ_H3_KEY_FILE` | HTTP/3 서버 인증서와 개인 키의 절대 경로 |
| `TWENTYQ_IRIS_BASE_URL` | HTTPS Iris 주소. 전송은 `h3`이며 사설 CA와 서버명은 `TWENTYQ_IRIS_H3_CA_FILE`, `TWENTYQ_IRIS_H3_SERVER_NAME`으로 지정 |
| `TWENTYQ_IRIS_BOT_TOKEN`, `TWENTYQ_IRIS_WEBHOOK_TOKEN` | 발송용 토큰과 HMAC v3 수신 토큰 |
| `TWENTYQ_API_KEY`, `ADMIN_API_KEY` | 조회 및 관리용 `X-API-Key`. 서로 다른 값을 사용 |
| `TWENTYQ_GEMINI_API_KEY` | Gemini Developer API 전용 키 |
| `TWENTYQ_DECISION_SCOPE_MIN`, `TWENTYQ_DECISION_ANSWER_MIN`, `TWENTYQ_DECISION_ACCEPT_MIN`, `TWENTYQ_DECISION_VERDICT_MIN` | 용도별 필수 신뢰도 하한. 0 초과 1 이하 |
| `GOOGLE_CLOUD_PROJECT`, `GOOGLE_APPLICATION_CREDENTIALS` | Vertex AI 프로젝트와 서비스 사용자 소유의 ADC JSON 절대 경로. 권한 0400 또는 0600 |
| `LLM_TIMEOUT_SECONDS` | 기본 60초. 60초 이상이며 두 게임 워커의 시도 제한 시간 이내 |

토큰과 API 키는 각 이름 또는 `_FILE`을 붙인 파일 경로 중 하나만 설정합니다. 프로세스 환경이나 읽기 전용 마운트를 사용하고 실제 파일과 스냅샷은 Git 밖에 두십시오. 서버는 `.env`를 자동으로 읽지 않습니다. `TWENTYQ_REQUIRE_STATIC_SECRETS=true`는 로컬 API 인증 예외를 금지합니다. 웹훅 서명과 `X-Iris-Message-Id`는 항상 필요합니다.

`SERVER_HOST`와 `SERVER_PORT`의 기본값은 `127.0.0.1`과 `40258`입니다. TCP HTTP/1은 루프백에서 상태와 API를 제공하고 `TWENTYQ_H3_ADDR`의 UDP HTTP/3은 기본적으로 같은 주소에서 웹훅·상태·API를 제공합니다. `POST /webhook/iris`는 HTTP/3에서만 받습니다. `GET /health`는 프로세스를, `GET /ready`는 종료 여부와 DB 접근을 확인합니다.

`GET /api/twentyq/riddles`는 `X-Session-Id`를 사용합니다. `GET /api/twentyq/stats/rooms/{room}/users/{user}`는 `X-User-Id`가 일치해야 합니다. 인증한 호출자의 신원을 신뢰할 수 있는 프록시에서 지정하십시오. [관리 API](docs/admin.md)는 별도 키를 사용합니다. `ADMIN_USER_IDS`는 채팅 관리자 명령에 적용합니다. 차단 목록은 `TWENTYQ_BLOCKED_USER_IDS`와 `TWENTYQ_BLOCKED_CHAT_IDS`, 방 허용 목록은 `TWENTYQ_ACCESS_ENABLED=true`와 `TWENTYQ_ALLOWED_CHAT_IDS`로 설정합니다.

`METRICS_ENABLED=true`일 때 `TWENTYQ_METRICS_AUTH_TOKEN`으로 보호된 `/metrics`와 `/diagnostics/workers`가 별도 루프백 주소에 열립니다. `TWENTYQ_METRICS_ADDR`의 기본값은 `127.0.0.1:40259`입니다. 모델 사용량은 관측 횟수와 토큰 합계를 구분합니다. 사용자 ID·질문·정답·인증값을 지표에 넣지 않습니다.

## 품질 검사

`make verify`가 로컬 전체 검사입니다. Rust 외에 Bash, GNU Make, Git, curl, tar, unzip, jq, ShellCheck 0.11 이상, Java 21, 루트리스 Podman, `.python-version`의 CPython과 uv 0.13.7 이상, cargo-audit 0.23.0, cargo-deny 0.22.3이 필요합니다. 최초 실행은 고정 도구, RustSec 공지와 PostgreSQL 19 이미지를 내려받습니다.

| 명령 | 확인하는 내용 |
|---|---|
| `make lint` | 셸 문법, ShellCheck, actionlint, ast-grep과 SQL·TLA+ 주석 규칙 |
| `make formal` | [입장](verification/tla/PendingAdmission/COVERAGE.md), [순서](verification/tla/PendingHead/COVERAGE.md), [판정 복구](verification/tla/DecisionRecovery/COVERAGE.md), [전송](verification/tla/ReplyDelivery/COVERAGE.md) 모델과 반례, 소스 대응 |
| `make rust` | rustfmt, 기본·전체 기능별 Clippy 경고 차단, 모든 타깃과 문서 테스트, 실행 파일 빌드 |
| `make migration` | 격리한 PostgreSQL 19에서 합성 원본을 내보내고 SQLite로 이관 |
| `make release` | 최적화 빌드와 릴리스 바이너리의 워커 설정 검사 |
| `make audit` | 의존성 공지, 라이선스, 출처, 중복 버전, 빌드 스크립트 검사 |

PR과 `main` 푸시에서 위 검사를 모두 실행합니다. `fast-gate`는 필수 작업 중 하나라도 건너뛰거나 실패하면 통과하지 않습니다. 의존성 검사는 매주, 수동 실행으로도 제공합니다.

`cargo audit`에서는 잠금 파일에만 남는 선택 의존성 `chrono`의 유지보수 중단 공지 `RUSTSEC-2026-0543` 한 건만 제외합니다. `cargo deny`에서는 지원하는 Linux x86_64·aarch64의 전체 기능 그래프에 `chrono`가 들어오면 차단합니다. 실제 빌드와 실행 테스트는 Linux x86_64 기준입니다.

라이선스는 [Apache-2.0](LICENSE)입니다.
