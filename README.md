# TwentyQ

Iris에서 한국어 스무고개를 진행하는 Rust 봇입니다. 방과 스레드마다 게임을 분리하고 전적은 방 단위로 합칩니다. 실행 상태는 로컬 SQLite에 저장합니다. 속성 질문과 정답은 1차로 Gemini Decisions API로 판정하고, 1차에서 확정되지 않은 질문과 정답 시도는 2차로 `gemini-helium` LLM으로 한 번 더 심사해 유보 없이 완결합니다. 힌트는 정답을 모르는 모델이 지금까지의 문답만 보고 고른 다음 질문을 일반 질문처럼 판정해 미수렴 판에서는 서로 다른 축의 최대 두 문답(`질문1 → 답1 · 질문2 → 답2`), 수렴한 판에서는 한 문답(`질문 → 답`)으로 보여 줍니다. 힌트 질문과 주제 후보 생성에는 기본적으로 Gemini Developer API(`gemini-helium`)를 사용합니다.

[![CI](https://github.com/park285/twentyq-bot-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/park285/twentyq-bot-rs/actions/workflows/ci.yml)

## 로컬에서 확인하기

Linux에서 `rust-toolchain.toml`이 지정한 Rust 1.101.0을 사용합니다. 아래 명령은 Google이나 Iris에 요청을 보내지 않습니다. 처음 빌드할 때는 공개 크레이트를 내려받습니다.

`iris-shared-llm` 0.1.0은 게시 전까지 `crates/iris-shared-llm`에 포함합니다. 별도의 `shared-rs` 체크아웃 없이 빌드할 수 있습니다. 사본은 직접 편집하지 않고 `shared-rs`의 `make llm-snapshot`으로 갱신합니다.

```sh
rustup toolchain install
cargo test --locked --all-targets
STACK_WORKER_PROFILE_FILE="$PWD/tests/fixtures/worker-profile.json" \
  cargo run --locked --bin twentyq -- --check-worker-profile
umask 077
cargo run --locked --bin twentyq-state -- fresh "$PWD/state/game.db"
cargo run --locked --bin twentyq-state -- check "$PWD/state/game.db"
cargo run --locked --bin twentyq-state -- templates init "$PWD/state/templates.db"
cargo run --locked --bin twentyq-state -- templates status "$PWD/state/templates.db"
```

서버는 게임 DB와 같은 전용 디렉터리에서 별도 파일 `templates.db`를 엽니다. 새 설치 때 한 번만 `templates init`으로 내장 `assets/game-messages.yml`(`twentyq/ko/v2`)을 게시하고, 기존 `twentyq/ko/v1` 파일은 `templates migrate`로 전역·방별 편집 내용을 승계해 전환하십시오. 파일이 없거나 명세 검증이 실패하면 기동을 거부합니다.

`templates status`와 `templates operation`도 소유자 잠금을 얻고 DB 스키마를 변경할 수 있습니다. 사전 점검은 보존용 백업과 분리한 사본에서 진행하고 [이관 결과 확인과 롤백](docs/sqlite.md#게임-메시지-게시) 절차를 따르십시오.

`fresh`는 새 파일에만 실행합니다. 기존 게임을 이어 갈 때는 `TWENTYQ_SQLITE_PATH`에 원래 SQLite 파일을 지정합니다. [SQLite 백업과 복구](docs/sqlite.md) 절차를 따르십시오. 이전 버전에서 이관한 파일도 그대로 사용합니다.

이 소스의 `check`는 DB를 읽기 전용으로 열어 출처, SQLite 무결성과 외래 키, 전적, 진행 중인 게임, 대기 요청, 미정산 답장과 큐 집계를 확인합니다. **`r0.1.2`의 `check`는 DB를 열 때 마이그레이션을 적용할 수 있습니다.** 실행 파일의 버전을 확인하지 못했다면 원본 대신 별도 사본에서만 점검하십시오.

### 게임 기록 재현

완료 기록이 있는 **격리된 백업 사본**에서 `twentyq-state export-games SNAPSHOT NEW_FILE`로 참가자별 집계를 내보낼 수 있습니다. 문답 수집을 켠 환경에서는 `export-replays`로 완료한 게임의 문답과 판정 경로를, `export-failures`로 속성 질문의 모델 오류를 따로 내보내 로컬에서 재생할 수 있습니다. [수집과 내보내기](docs/replay.md#문답-수집과-내보내기)에서 보관 기간, 개인정보 처리와 실행 명령을 확인하십시오.

공개 목록에 없는 주제를 맞힌 게임은 집계 파일에 정답 이름이 그대로 들어갑니다. 문답·실패 파일에는 목록 밖 주제의 이름과 장소 구분도 들어갑니다. 외부에 공유하기 전에 내용을 검토하십시오.

기본 Rust 테스트는 [합성 게임](tests/fixtures/replay.jsonl)과 [주제별 판정 사례](tests/fixtures/topic-checks.jsonl)를 함께 실행합니다. `make replay`는 비공개 `private/game-replay.jsonl`과 `private/topic-checks.jsonl`을 연결해 같은 절차를 실행합니다. [게임 재현 절차](docs/replay.md)에서 필요한 입력과 결과 해석 방법을 확인하십시오.

## 게임 진행

기본 명령 접두사는 `/20q`입니다. `TWENTYQ_COMMAND_PREFIX=/스자`를 지정하면 한국어 도움말 이미지도 사용할 수 있습니다. 일반 채팅에서 게임을 시작하면 시작 메시지의 `chatLogId`를 답장의 `threadId`로 지정합니다. 기존 스레드에서는 수신한 `threadId`를 유지합니다. 대기 안내, 이미지, 대체 텍스트와 긴 답장의 모든 조각도 같은 스레드로 보냅니다. 일반 채팅의 모델 조회는 해당 방에 바로 답합니다.

| 입력 예 | 처리 |
|---|---|
| `/20q` | 명령어 안내 |
| `/20q 시작 생물` | 새 게임을 시작하거나 기존 게임으로 복귀 |
| `/20q 시작 식재료`, `/20q 시작 음식 식재료` | 음식 중 식재료를 골라 시작 |
| `/20q 물에서 사나요?` | 예, 아마도 예, 아마도 아니오, 아니오 중 하나로 판정 |
| `/20q 정답 고양이` | 정답 시도. 정답 시도 후 같은 방·스레드에서 30초 대기 |
| `/20q 힌트`, `/20q 현황` | AI가 고른 다음 질문과 답을 힌트로 한 번 받기, 질문 기록과 현황 조회 |
| `/20q 포기`, `/20q 동의` | 시작·질문·정답 시도·힌트로 참여한 사람만 투표합니다. 투표 중 합류한 사람까지 포함한 과반수의 동의로 종료합니다. 필요한 표는 최대 3표입니다. |
| `/20q 전적`, `/20q 전적 룸 일간` | 개인 또는 방 전적 조회 |
| `/20q 모델` | 모델과 전송 방식 조회 |

답변·현황·게임 재개 시 주제와 남은 힌트 횟수 아래에 틀린 정답과 표시할 힌트를 모아 보여 줍니다. 이전 문답은 번호순으로 나열하고 최신 문답은 마지막 줄에 `▶`로 표시합니다. 여러 말풍선으로 나뉘어도 최신 질문과 답변은 마지막 말풍선에 함께 표시합니다.

```text
[장소 → 공간·시설·건축] 힌트 1회 남음
틀린 정답: 공원

이전 문답
Q1 지구에 있는 장소임? → 예
Q2 아시아에 있는 장소임? → 아니오

▶ Q3 유럽에 있는 장소임? → 아니오
```

한 말풍선에 500자까지 담습니다. 빈 줄과 `이전 문답` 제목 때문에 말풍선이 늘면 빈 줄부터 줄이고 필요하면 제목을 뺍니다. 제목이 첫 문답과 따로 떨어질 때도 제목을 뺍니다. 힌트는 사용한 뒤 다섯 문항마다 답변에 함께 표시합니다.

질문 40개를 다 쓴 뒤에도 남은 힌트를 쓸 수 있습니다. 이때는 정답이나 별칭의 일부, 개념의 뜻, 속담의 장면을 드러내는 질문보다 간접적인 단서를 먼저 고릅니다. 그중 ‘예’로 확정된 질문이 있으면 우선합니다. 이미 공개한 분류를 그대로 되묻는 후보는 제외합니다.

장소 게임에서 ‘한국에 있어?’라고 물으면 공항 같은 장소 유형은 한국에 실제 사례가 있는지, 서울 같은 지명은 그곳 자체가 한국에 있는지 판단합니다. ‘한국에만 있어?’는 다른 나라에 있는지도 따집니다. [장소 질문의 판정 기준](docs/decisions.md#장소-질문의-범위)을 참고하십시오.

분류를 생략하면 영화를 제외한 여섯 대분류에서 출제합니다. 영화 문제는 `/20q 시작 영화` 또는 `/20q 시작 한국 영화`처럼 직접 고릅니다. 형식 오류·정책 차단·외부 확인 필요 응답과 공급자 오류에서는 점수와 정답 대기 시간을 바꾸지 않습니다. [판정 설계와 한국어 평가 방법](docs/decisions.md)에서 임계값을 정하는 절차를 확인하십시오.

질문은 한 번에 하나씩 보내십시오. 쉼표가 있어도 한 문항으로 처리합니다.

질문과 정답은 한 문항에 250자까지 받습니다. 정답은 `정답`과 질문 어미를 뺀 본문으로 길이를 셉니다. 한 게임의 속성 질문은 40개까지입니다. 투표는 2분 뒤 종료되며 다시 요청해도 연장되지 않습니다.

개인 전적의 총 판수는 누적 완료 횟수입니다. 이관된 게임의 분류별 내역이 일부 없으면 분류별 합계와 다를 수 있습니다. 방 전적은 같은 방의 스레드를 합산하며 기간을 생략하면 최근 1년을 조회합니다. 일간·주간·월간은 각각 한국 시간 오늘, 이번 주 월요일, 이번 달 1일의 0시부터 조회 시각까지입니다. 화면에는 최근의 서로 다른 오답을 최대 10개 표시하고 생략한 개수를 덧붙입니다. 전적은 한 게임에서 한 사람이 같은 오답을 여러 번 내도 한 건으로 셉니다.

`관리자 강제종료`는 현재 게임을 포기로 정산합니다. 결과를 확인하지 못한 모델 호출 기록은 검토 대상으로 남습니다. `관리자 전체삭제`는 현재 방 또는 스레드의 진행 상태를 초기화합니다. [삭제 범위와 복구 기준](docs/sqlite.md#게임별-격리와-초기화)을 확인하십시오.

### 주제와 정답 범위

[출제 목록](assets/topics)에는 7개 대분류와 16개 중분류에 걸쳐 6,758문제가 있습니다. 내장 문제는 시작과 재개, 현황에 대분류와 중분류를 화살표(`→`)로 구분해 함께 표시합니다. 예를 들어 ‘바이올린’의 첫 단서는 `[주제:사물 → 도구·문화·여가]`입니다. 외부 모델이 내장 문제를 고르면 같은 단서와 정답 기준을 적용합니다. 목록에 없는 새 문제는 대분류만 표시합니다.

| 대분류 | 문제 수 | 중분류 |
|---|---:|---|
| [생물](assets/topics/organism.json) | 751 | 동물, 식물·균류·미생물 |
| [음식](assets/topics/food.json) | 884 | 요리·간식·음료, 식재료 |
| [사물](assets/topics/object.json) | 1,383 | 생활·의류·잡화, 도구·문화·여가, 기기·교통·설비 |
| [장소](assets/topics/place.json) | 1,201 | 공간·시설·건축, 자연·지역 |
| [개념](assets/topics/concept.json) | 1,295 | 마음·생활, 사회·문화, 자연·과학·추상 |
| [영화](assets/topics/movie.json) | 637 | 한국 영화, 해외 영화 |
| [표현](assets/topics/saza.json) | 607 | 사자성어, 속담 |

중분류 이름만 입력해도 됩니다. `/20q 시작 도구문화여가`, `/20q 시작 사물 → 도구·문화·여가`, `/20q 시작 사물 도구·문화·여가`는 같은 범위에서 고릅니다. `/20q 시작 속담`은 속담만, `/20q 시작 사자성어`는 사자성어만 냅니다. 둘을 섞으려면 `/20q 시작 표현`이나 기존 `/20q 시작 사자성어/속담`을 사용합니다. 게임이 이미 진행 중이면 새로 입력한 분류와 관계없이 기존 게임을 재개합니다.

‘초밥’은 ‘스시’로 맞힐 수 있고 최근에 ‘스시’가 나왔다면 ‘초밥’도 다시 뽑지 않습니다. ‘물냉면’과 ‘비빔냉면’은 조리 방식이 달라 별개로 출제합니다. [세부 분류별 문제 수와 정답 기준](docs/topics.md)에서 더 많은 사례를 확인할 수 있습니다. [이전 문제](assets/topic-archive.json)는 [게임 기록 재현](docs/replay.md)에 사용합니다.

## 서버 실행

서버는 `cargo run --release --locked --bin twentyq -- --serve`로 명시적으로 실행합니다. 서버를 실제 Iris와 연결하면 메시지가 전송되고 Google과 선택한 주제 생성 서비스에서 사용료가 발생할 수 있습니다. 테스트에는 로컬 모의 서버, 임시 인증서와 합성 데이터만 사용합니다.

| 설정 | 의미 |
|---|---|
| `TWENTYQ_SQLITE_PATH` | 초기화된 DB 파일의 절대 경로. 로컬 디스크의 서비스 전용 디렉터리 사용 |
| `STACK_WORKER_PROFILE_FILE` | [프로필 예시](tests/fixtures/worker-profile.json)와 같은 포맷의 파일. `--check-worker-profile`로 프로필 자체를 확인합니다. 서버 시작 시 모델 제한 시간과의 조합도 검사합니다. |
| `TWENTYQ_H3_CERT_FILE`, `TWENTYQ_H3_KEY_FILE` | HTTP/3 서버 인증서와 개인 키의 절대 경로 |
| `TWENTYQ_IRIS_BASE_URL` | HTTPS Iris 주소. 전송은 `h3`이며 사설 CA와 서버명은 `TWENTYQ_IRIS_H3_CA_FILE`, `TWENTYQ_IRIS_H3_SERVER_NAME`으로 지정 |
| `TWENTYQ_IRIS_BOT_TOKEN`, `TWENTYQ_IRIS_WEBHOOK_TOKEN` | 발송용 토큰과 HMAC v3 수신 토큰 |
| `TWENTYQ_API_KEY`, `ADMIN_API_KEY` | 조회 및 관리용 `X-API-Key`. 서로 다른 값을 사용 |
| `TWENTYQ_GEMINI_API_KEY` 또는 `GEMINI_API_KEY` | 두 이름 중 하나만 지정. Decisions와 기본 생성 경로가 이 키를 함께 사용 |
| `LLM_PROVIDER` | 힌트 질문 생성·2차 심사·기본 주제 생성에 사용할 `gemini` (기본값) 또는 `vertex`. 1차 판정은 항상 Gemini Decisions API 사용 |
| `TOPIC_PROVIDER` | 주제 후보 생성만 다른 서비스에 맡기려면 `openai` 또는 `anthropic` 지정. 생략하면 `LLM_PROVIDER`를 따르며 `gemini`와 `vertex`는 `LLM_PROVIDER`와 같은 값만 허용 |
| `TOPIC_MODEL` | `openai` 또는 `anthropic`일 때만 필수. 각각 Responses 또는 Messages의 구조화 출력을 지원하는 모델 ID 지정. Google 경로에서는 설정하지 않음 |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` | 선택한 주제 생성 서비스의 키 또는 해당 `_FILE` 경로. Google 키는 별도로 필요 |
| `ANTHROPIC_WORKSPACE_ID` | `TOPIC_PROVIDER=anthropic`일 때만 지정할 수 있는 선택 항목 |
| `TWENTYQ_REPLAY_CAPTURE` | 기본값 `false`. 켜면 완료한 게임의 문답과 판정 근거, 실패한 속성 질문과 오류 정보를 각각 21일간 보관합니다. 질문 본문에 개인정보가 포함될 수 있습니다 |
| `TWENTYQ_REPLAY_CAPTURE_UNTIL` | 선택 사항. RFC 3339 시각에 새 기록 수집을 종료합니다. 생략하면 수집을 끌 때까지 유지합니다 |
| `TWENTYQ_DECISION_REVIEW_ENABLED` | 기본값 `true`. 1차 판정의 신뢰도 부족·동률·미분류를 항상 LLM(`gemini-helium`)으로 한 번 심사해 완결합니다. `false`는 기동을 거부합니다 |
| `CHAT_MODEL`, `GEMINI_THINKING_LEVEL` | `gemini`의 기본 모델은 `gemini-helium`. 추론 수준은 `gemini`와 `vertex` 모두 `low` (기본값), `medium`, `high` 중 선택하며, 힌트 생성만 수렴한 판에서 최소 `medium` 사용 |
| `TWENTYQ_DECISION_SCOPE_MIN`, `TWENTYQ_DECISION_ANSWER_MIN`, `TWENTYQ_DECISION_ACCEPT_MIN`, `TWENTYQ_DECISION_VERDICT_MIN` | 용도별 필수 신뢰도 하한. 0 초과 1 이하 |
| `GOOGLE_CLOUD_PROJECT`, `GOOGLE_APPLICATION_CREDENTIALS` | `LLM_PROVIDER=vertex`일 때만 필요. 프로젝트 ID와 서비스 사용자 소유의 ADC JSON 절대 경로. 권한 0400 또는 0600 |
| `VERTEX_MODEL`, `GOOGLE_CLOUD_LOCATION` | Vertex AI 생성·2차 심사 모델은 기본 `gemini-helium`, 위치는 `global`만 지원 |
| `LLM_TIMEOUT_SECONDS` | 생성 요청의 기본값과 최솟값은 60초입니다. 1차 Decisions 요청은 15초로 제한합니다. `webhook_inbox` 워커의 시도 시간(`attempt_timeout`)은 이 값에 정산 제한 시간의 2배와 2차 심사 제한 시간 15초를 더한 값 이상이어야 합니다(기본 시도 85초·정산 5초 프로필에서는 60초만 허용하며, 더 큰 값을 쓰려면 시도 시간도 함께 늘려야 합니다). |

토큰과 API 키는 각 이름 또는 `_FILE`을 붙인 파일 경로 중 하나만 설정합니다. 프로세스 환경이나 읽기 전용 마운트를 사용하고 실제 파일과 스냅샷은 Git 밖에 두십시오. 서버는 `.env`를 자동으로 읽지 않습니다. `TWENTYQ_REQUIRE_STATIC_SECRETS=true`는 로컬 API 인증 예외를 금지합니다. 웹훅 서명과 `X-Iris-Message-Id`는 항상 필요합니다.

`TOPIC_PROVIDER=openai` 또는 `anthropic`을 명시하면 `/20q 시작`과 `/20q 시작 생물`처럼 중분류를 지정하지 않은 새 게임마다 선택한 서비스에 한 번 요청하며 비용이 발생할 수 있습니다. 요청한 분류와 제외할 분류·주제 목록만 보내고 힌트와 판정 기록은 보내지 않습니다. 거절, 시간 초과, 중복·부적격 응답에도 재시도하거나 다른 공급자나 내장 문제로 바꾸지 않습니다. 진행 중인 게임은 그대로 재개합니다. 중분류를 지정하거나 잘못된 분류를 입력하면 내장 목록에서만 고릅니다. 외부 공급자를 지정하지 않으면 기존처럼 내장 목록을 먼저 사용합니다.

`SERVER_HOST`와 `SERVER_PORT`의 기본값은 `127.0.0.1`과 `40258`입니다. TCP HTTP/1은 루프백에서 상태와 API를 제공하고 `TWENTYQ_H3_ADDR`의 UDP HTTP/3은 기본적으로 같은 주소에서 웹훅·상태·API를 제공합니다. `POST /webhook/iris`는 HTTP/3에서만 받습니다. `GET /health`는 프로세스를, `GET /ready`는 종료 여부와 DB 접근을 확인합니다.

`TWENTYQ_HEALTH_ADDR`에 별도 루프백 주소와 포트를 지정하면 API와 연결 한도를 공유하지 않는 `/health`와 `/ready` 전용 리스너를 엽니다. `twentyq --check-health`는 이 주소의 `/ready`가 HTTP 200을 반환할 때만 성공합니다. HTTP/3 연결은 외부에서 별도로 확인하십시오. HTTP/1 리스너는 연결 수락에 실패하면 표준 오류에 기록하고 5ms부터 최대 1초까지 간격을 늘리며 다시 시도합니다. 실패가 계속돼도 프로세스는 종료되지 않습니다. `--check-health`는 상태 확인 전용 리스너만 검사하므로 API와 지표 리스너의 장애는 표준 오류의 `HTTP/1 accept failed` 기록이나 해당 포트의 응답으로 확인하십시오.

`GET /api/twentyq/riddles`는 `X-Session-Id`에 세션 키 원문을 UTF-8 바이트로 한 번만 전송합니다(방과 스레드는 각각 최대 256자, 제어문자 금지, 키 전체는 최대 2,068바이트). 예를 들어 `roomthread:v2:3:방:100`, `roomthread:v2:3:a/b:100`입니다. 헤더에서 `%`는 문자 그대로이며 URL 디코딩하지 않습니다. `GET /api/twentyq/stats/rooms/{room}/users/{user}`는 `X-User-Id`가 일치해야 합니다. 인증한 호출자의 신원을 신뢰할 수 있는 프록시에서 지정하십시오. [관리 API](docs/admin.md)는 별도 키를 사용하며 외부 HTTP/3에서는 기본적으로 차단되고 `TWENTYQ_ADMIN_H3_ENABLED=true`(32바이트 이상 `ADMIN_API_KEY` 필수)로만 허용합니다. `ADMIN_USER_IDS`는 채팅 관리자 명령에 적용합니다. 차단 목록은 `TWENTYQ_BLOCKED_USER_IDS`와 `TWENTYQ_BLOCKED_CHAT_IDS`, 방 허용 목록은 `TWENTYQ_ACCESS_ENABLED=true`와 `TWENTYQ_ALLOWED_CHAT_IDS`로 설정합니다.

`METRICS_ENABLED=true`일 때 `TWENTYQ_METRICS_AUTH_TOKEN`으로 보호된 `/metrics`와 `/diagnostics/workers`가 별도 리스너에 열립니다. `TWENTYQ_METRICS_ADDR`의 기본값은 `127.0.0.1:40259`이며 루프백 이외 주소에 바인딩하려면 `TWENTYQ_METRICS_ALLOW_NON_LOOPBACK=true`와 공백 없는 32바이트 이상의 `TWENTYQ_METRICS_AUTH_TOKEN`이 필요합니다. 사용자 ID·질문·정답·인증값을 지표에 넣지 않습니다.

모델 사용량은 관측 횟수와 토큰 합계를 구분합니다. 1차 판정에는 `twentyq_decisions_`, 추가 심사에는 `twentyq_review_`, Google 생성 지표에는 설정에 따라 `twentyq_gemini_` 또는 `twentyq_vertex_` 접두사를 씁니다. 외부 주제 생성은 `twentyq_openai_` 또는 `twentyq_anthropic_`으로 따로 집계하며 서비스가 보고하지 않은 총 토큰 수는 추산하지 않습니다. 생성 토큰의 누적값이 64비트 부호 없는 정수의 한도에 이르면 해당 항목만 최댓값을 유지합니다.

`/metrics`의 `twentyq_webhook_responses_total{status}`는 HTTP/3 `POST /webhook/iris` 처리기가 반환한 상태별 건수입니다. `twentyq_webhook_counter_start_timestamp_seconds`는 이 집계를 시작한 시각입니다. 수신함에 넣기 전의 인증·본문 검증 실패도 셉니다. 상태는 `200`, `400`, `401`, `408`, `413`, `415`, `503`, `other`로 구분합니다. 다른 경로·메서드와 HTTP/1 요청, 처리기에 도달하지 않은 연결 실패는 제외합니다.

`200`에는 중복 요청도 포함되지만 `twentyq_webhook_last_accepted_timestamp_seconds`는 새 수신함 행의 저장을 확인했을 때만 갱신합니다. 값은 해당 행의 생성 시각(Unix 초, 밀리초 정밀도)이며 재시작 후 첫 신규 접수 전에는 표시하지 않습니다.

발송 로그와 HTTP 연결·종료 진단, 서비스 오류는 하나의 대기열을 통해 표준 오류에 비동기로 씁니다. 256건이 쌓이거나 출력 스레드를 시작할 수 없으면 새 로그를 버립니다. 서비스 종료 시에는 대기열에 여유가 있을 때만 최대 100밀리초 동안 출력을 기다립니다. 남은 로그가 유실돼도 발송 정산과 서비스 종료 코드는 유지됩니다. `event=reply_delivery`에서 `submission`은 이번 발송 시도의 Iris 응답 분류이고 `result`는 발송함 정산 결과입니다. `queued`는 Iris 큐 접수이지 채팅방 전달 확인이 아닙니다. `advanced`는 중간 조각, `accepted`는 마지막 조각의 접수 기록을 저장했다는 뜻입니다. `retry`와 `outcome_unknown`은 각각 재시도 예정과 결과 불명이며, `dead`, `permanent_conflict`, `manual_review`는 자동 발송이 끝난 상태입니다. `not_attempted`는 이번에 발송을 시도하지 않았다는 뜻입니다. `fenced`, `failed`, `commit_unknown`은 각각 소유권 상실, 처리 실패, 커밋 결과 불명으로 접수 기록을 확정하지 못한 경우입니다.

대기열 깊이는 지금 점유 가능한 방별 선두 수입니다. 앞선 요청을 처리 중인 방은 제외합니다. 수집 실패 시 `twentyq_backlog_snapshot_success`는 0이고 마지막 성공 시각은 유지합니다. 다음 성공까지 상태별 행 수는 내보내지 않습니다. 스트리밍 요청은 실패하더라도 동일 응답에서 확인한 마지막 누적 사용량을 한 번만 집계합니다.

## 처리량과 장애 복구

발송할 답장이 있을 때만 Iris의 `/ready`를 확인합니다. 200이 아니거나 연결에 실패하면 발송 가능한 답장을 선점하지 않고 2초 뒤 다시 확인합니다. 이때도 유효한 임대가 없는 답장의 기한과 시도 한도를 확인합니다. 한도에 도달하면 시도 횟수를 늘리지 않고 미발송 건은 `dead`로 종료하며 결과 불명 건은 `manual_review`로 보존합니다. `twentyq_reply_iris_probe_failures_total`은 이때 실패한 확인 횟수입니다. 웹훅 접수와 게임 처리는 계속합니다. 발송 중 오류가 나면 해당 답장만 기존 규칙에 따라 정산하고, 다음 답장을 가져오기 전에 준비 상태를 다시 확인합니다. 자동 재발송 기한은 늘리지 않습니다. 전송하지 않고 종료한 답장도 기존 정책에 따라 종료 시점부터 최소 168시간 동안 종료 기록을 보관합니다.

종료 요청이 오면 HTTP/3 서버는 진행 중인 요청과 응답 전송 확인을 최대 15초 기다립니다. 강제 종료된 연결이 있으면 표준 오류에 처리 중인 요청 수(`active_requests`)와 전송 확인 대기 수(`pending_acks`)를 기록합니다. 요청 처리가 모두 끝났다면 수신 확인이 늦어도 정상 종료할 수 있습니다. 이 기록만으로 상대가 응답을 받았는지는 알 수 없습니다. 처리 중인 요청이 남거나 워커·웹훅·DB 쓰기가 종료 기한을 넘기면 종료 코드는 1입니다.

웹훅 검증 기록과 수신 기록은 각각 최대 128건까지 모아 별도 트랜잭션으로 저장합니다. 서명 검증 기록은 200ms, 수신 저장은 10초 안에 처리해야 합니다. 저장이 확정돼야 성공 응답을 반환합니다. HTTP 503이더라도 서명 검증 기록은 남아 있을 수 있습니다. 재전송 시 같은 메시지 ID를 유지하고 새 nonce로 서명하십시오. 이미 접수한 메시지는 최초 본문을 유지합니다.

판정 준비 중 시간이 초과되거나 저장소 경합이 확인되면 SQLite에서 현재 임대와 호출 표식을 다시 확인합니다. 호출 표식이 없을 때만 워커 설정에 따라 대기 시간을 늘려 가며 재시도합니다. 표식이 남아 있으면 검토 대상으로 보존하며 다음 작업자도 모델을 다시 호출하지 않습니다. 판정이 길어질 때 보내는 처리 안내만 저장소 경합으로 기록하지 못하면 안내를 생략하고 진행 중인 판정을 계속합니다.

게임 정산은 일시적인 쓰기 경합으로 저장이 시작되지 않았거나 취소가 확정됐을 때만 같은 임대로 다시 시도합니다. 쓰기 한 번의 제한 시간은 워커 설정을 따르며 전체 정산 대기 한도는 그 두 배입니다. 커밋 여부가 불명확하면 다시 저장하지 않습니다.

`twentyq_storage_contention_total`은 워커가 처리한 저장소 경합 횟수입니다. 한 주기에 임대 갱신이 두 번 모두 경합으로 막히면 한 건으로 셉니다. 기존 임대는 연장되지 않으며 다음 모델 호출과 최종 정산 전에 소유권을 다시 확인합니다.

작업자는 같은 스레드의 요청을 순서대로 처리합니다. 서로 다른 스레드는 빈 작업자 수만큼 함께 가져옵니다. 게임 상태와 답장을 SQLite에 모아 저장할 때 각 게임에 저장점을 설정합니다. 한 게임을 되돌리더라도 다른 게임의 변경은 유지하며, 전체 커밋이 끝나야 성공을 알립니다. 발송 작업자는 직전 응답을 정산하면서 다음 답장 한 건을 가져올 수 있습니다. 다음 전송은 커밋이 끝난 뒤 시작합니다.

발송함의 `accepted`는 Iris가 답장을 대기열에 접수했다는 뜻입니다. 접수 뒤 카카오톡 발송에 실패해도 상태를 조회하거나 다시 보내지 않으므로, 최종 결과는 Iris의 `/reply-status`에서 확인하십시오.

미확정 Iris 전송은 같은 요청 ID로만 재시도합니다. 이전 결과가 불분명한 상태에서 본문 불일치가 확인되면 원본을 수동 검토 대상으로 남깁니다. 확정 거절에 따른 이미지 대체 텍스트에도 원본 기한을 적용합니다. 최종 답장이 이미 접수된 경우 늦은 대기 안내는 보내지 않습니다.

이미 전송 시도가 있었던 대기 안내를 복구할 때는 SDK의 재발급 ID와 본문 해시가 일치해야 기존 안내를 그대로 사용합니다. 다른 ID로 저장된 최종 답장이나 잘못된 진행 기록은 해당 작업만 격리합니다. 손상된 게임 기록이 있어도 도움말·모델·전적 조회와 해당 범위의 전체삭제는 처리할 수 있습니다.

## 품질 검사

`make verify`가 로컬 전체 검사입니다. Rust 외에 Bash, GNU Make, Git, curl, tar, unzip, jq, ShellCheck 0.11 이상, Java 21, `.python-version`의 CPython과 uv 0.13.7 이상, cargo-audit 0.23.0, cargo-deny 0.22.3이 필요합니다. 최초 실행은 고정 도구와 RustSec 공지를 내려받습니다.

| 명령 | 확인하는 내용 |
|---|---|
| `make lint` | `scripts/ci/check-shellcheck.sh`가 셸 스크립트와 Git 훅을 한 번 검사하고, actionlint·ast-grep과 SQL·TLA+ 주석 규칙을 실행합니다. |
| `make formal` | 모델 디렉터리와 등록 목록 일치, 숨김 `.cfg` 거부, [순서](verification/tla/InboxHead/COVERAGE.md)·[판정 복구](verification/tla/DecisionRecovery/COVERAGE.md)·[전송](verification/tla/ReplyDelivery/COVERAGE.md)의 설정 봉인과 지정한 반례, 소스 대응 |
| `make rust` | rustfmt, 모든 타깃의 Clippy 경고 차단과 테스트. 선택 기능이 없어 Clippy는 한 번 실행 |
| `make test` / `make build` | 모든 타깃 테스트 / 디버그 실행 파일 빌드 |
| `make release` | 최적화 빌드와 릴리스 바이너리의 워커 설정 검사 |
| `make audit` | 의존성 공지, 라이선스, 출처, 중복 버전, 빌드 스크립트 검사 |

PR과 `main` 푸시에서 위 검사를 모두 실행합니다. `fast-gate`는 필수 작업 중 하나라도 건너뛰거나 실패하면 통과하지 않습니다. 의존성 검사는 매주, 수동 실행으로도 제공합니다.

`cargo audit`에서는 잠금 파일에만 남는 선택 의존성 `chrono`의 유지보수 중단 공지 `RUSTSEC-2026-0543` 한 건만 제외합니다. `cargo deny`에서는 지원하는 Linux x86_64·aarch64의 전체 기능 그래프에 `chrono`가 들어오면 차단합니다. 실제 빌드와 실행 테스트는 Linux x86_64 기준입니다.

라이선스는 [Apache-2.0](LICENSE)입니다.

## Linux ARM64 서비스 이미지

서비스 릴리스는 `VERSION`으로 관리합니다. Rust 도구 모음에 `aarch64-unknown-linux-gnu` 타깃이 필요하며 빌드 호스트에서 Zig, cargo-zigbuild와 Podman을 사용합니다. 깨끗한 체크아웃에서 아래 명령을 실행합니다.

```sh
set -eu
test -z "$(git status --porcelain)"
revision="$(git rev-parse HEAD)"
version="$(cat VERSION)"
cargo zigbuild --release --locked --target aarch64-unknown-linux-gnu.2.39 --bins
context="$(mktemp -d)"
install -m 0755 target/aarch64-unknown-linux-gnu/release/twentyq target/aarch64-unknown-linux-gnu/release/twentyq-state "$context/"
podman build --platform linux/arm64 --network none -f deploy/Containerfile \
  --build-arg "VERSION=$version" --build-arg "REVISION=$revision" \
  -t "localhost/twentyq-bot-rs:$version" "$context"
```

기본 진입점은 `/app/twentyq --serve`입니다. 상태 관리용 진입점은 `/app/twentyq-state`입니다. 새 설치에서만 빈 전용 디렉터리에 실행 UID(이미지 기본값 1000)의 쓰기 권한을 설정하고 `fresh`를 한 번 실행합니다. 기존 DB로 전환하기 전에는 프로세스를 멈추고 복원 가능한 사본을 준비합니다. 모든 상태 관리 명령에 서비스와 같은 UID와 네임스페이스를 사용합니다. 읽기 전용 루트에서는 DB 디렉터리와 별도로 `--tmpfs /tmp:rw,noexec,nosuid,nodev,size=64m,mode=1777`을 지정합니다. 인증 설정은 실행 시 별도로 주입합니다. 외부 연결을 막고 준비 상태만 검사할 때는 네트워크를 `none`으로 두고 컨테이너의 네트워크 네임스페이스 안에서 `/health`와 `/ready`를 확인합니다.
