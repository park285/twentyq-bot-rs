# 질문과 정답 판정

[Gemini Decisions API 가이드](https://aistudio.google.com/docs/decisions-api#best-practices)와 [REST 계약](https://aistudio.google.com/api-reference/decisions/create-decision)을 기준으로 `gemini-decision-2`에 `POST /v1beta/decisions`를 보냅니다. 요청당 하나의 공유 입력과 독립적으로 답할 수 있는 `choice` 질문을 사용합니다. 응답의 자연어를 해석해 점수를 결정하는 경로는 없습니다.

| 입력 | 독립 질문 | 게임의 처리 |
|---|---|---|
| 속성 질문 | `scope`와 `answer` | 진행 가능 여부를 먼저 확인하고, 진행할 수 있으면 네 단계 답변 중 하나를 사용 |
| 정답 시도 | `scope`와 `identity`, `alias`, `boundary` | 엄격한 동일성·통용 별칭·의미 범위를 한 번에 평가. 각 판단을 통과한 뒤 정족수 적용 |
| 명백히 일치하는 정답 | 로컬 문자열 비교 | 호환 문자·대소문자·공백과 명확한 질문 어미만 처리. 숨은 답의 마지막 글자는 보존 |

`questions`에 고정된 질문·기준·`other`를 두고 사용자 문장은 `input` 안의 데이터로만 보냅니다. 방·사용자·발신자·메시지 ID, 인증값, 이전 사고 서명은 입력 필드에 포함하지 않습니다. 질문 본문에는 사용자가 입력한 정보가 있을 수 있습니다. 운영자는 해당 내용을 외부 서비스로 전송할 수 있는지 먼저 확인해야 합니다. 본문에서 모든 개인 정보를 제거해 주는 기능은 없습니다.

[Google의 문항 작성 지침](https://aistudio.google.com/docs/decisions-api#best-practices)에 따라 각 문항은 다른 문항의 답이나 질문 키 없이도 판단할 수 있도록 작성합니다. 선택지 키는 API에서 정렬하므로 위치를 가리키는 문구를 피하고 `other`의 의미를 직접 기술합니다. 여러 문항의 결과는 Rust에서 조합합니다. 기준별 정족수와 동률 유보는 게임 정책입니다.

1차 판정과 2차 심사는 [같은 네 단계 기준](../src/game/property_scale.txt)을 읽습니다. 정의, 분류, 기능, 필수 조건, 전칭과 존재는 사실의 참거짓에 따라 ‘예’ 또는 ‘아니오’로 답합니다. ‘모든 새가 날 수 있는 것은 아니다’는 날지 못하는 새가 한 종류만 있어도 참입니다. ‘어떤 새도 날 수 없다’는 날 수 있는 새가 한 종류만 있어도 거짓입니다.

빈도와 습관은 흔하면 ‘아마도 예’, 드물면 ‘아마도 아니오’로 답합니다. 예를 들어 우산을 햇볕을 가리는 데 쓸 수도 있는지 물으면 ‘예’, 맑은 밤에도 보통 챙기는지 물으면 ‘아마도 아니오’입니다. 명사나 짧은 구만으로 된 질문도 대상과의 관련 정도에 따라 네 단계로 답합니다.

정답 시도에서는 표준어와 방언, 번역과 음역, 약칭이 같은 대상을 뜻할 때 인정합니다. 명칭과 범위 문항, 2차 심사에 [세부 유형과 부분을 구별하는 기준](../src/game/guess_relation.txt)을 함께 적용합니다. ‘왼쪽 눈’은 ‘눈’에 방향을 붙여 범위를 좁힌 이름이라 근접입니다. ‘미국’은 ‘아메리카 대륙’에 위치하며 두 이름의 관계는 오답입니다. 생물 이름은 언어별 표준명이 같은 종을 뜻하는지 봅니다. 동일성 문항은 근접을 고를 수 없으므로 기존처럼 동일한 대상만 승인합니다.

속성 질문에는 현재 주제와 허용된 상세 정보, 최근 문답 최대 40개를 순서대로 넣습니다. 최종 직렬화 크기가 240 KiB를 넘으면 오래된 문답부터 통째로 제외합니다. 정답 시도에는 과거 문답을 보내지 않습니다. 한국어·영어의 명시적인 지시문 공개 요구 일부는 로컬에서 먼저 차단합니다. 가드가 모든 표현을 포괄하지는 않습니다.

응답은 최대 32 KiB이며 JSON 중복 키, 빠지거나 추가된 질문, 잘못된 선택지와 확률, 합계·신뢰도 불일치를 거부합니다. 동률·미분류는 표를 만들지 않습니다. 속성 질문에서는 단일 선택지가 `TWENTYQ_DECISION_ANSWER_MIN` 이상이거나, `usually_yes`가 최상위이고 `yes`가 모든 반대·`other` 선택지보다 크면서 `usually_yes + yes`가 하한 이상(또는 `usually_no`와 `no`의 대칭 조건)일 때 1차 네 단계 답을 확정합니다. 정답 심사 세 표가 모두 있고 약한 표를 모두 승인 또는 모두 거절로 바꿔도 결과가 같으면 1차 판정을 확정합니다. 또한 `scope`가 확실한 `play`이고 나머지 표가 어떤 판정이든 정족수 결과가 `REJECT`로 고정되는 경우(예: 확실한 거절 2표와 동률·`other` 1표)에도 추가 심사 없이 1차 오답으로 확정합니다. `아마도 예`와 `아마도 아니오`는 일반적인 경향과 단답·유사성 질문의 부분적·간접적 연관을 가리킵니다.

두 인접 확률을 더할 때에만 이진 부동소수점 반올림을 보정합니다. 작은 항에서 합과 큰 항의 차이를 뺀 나머지가 양수이고, 합 바로 다음 표현값이 하한에 닿을 때만 하한을 충족한 것으로 봅니다. 예를 들어 `0.70 + 0.20`은 하한 `0.90`을 충족합니다. 정확히 표현되는 `0.50 + 0.25`는 하한 `0.7500000000000001`을 충족하지 않습니다. 개별 표의 신뢰도, 범위 분류와 정답 정족수에는 이 보정을 적용하지 않습니다.

로컬 정답 판정은 원문과 대상 이름·별칭을 대조하고 질문 어미를 한 번만 허용합니다. `고양이야?`는 `고양이`와 일치하고 `마야인가요?`는 `마`와 일치하지 않습니다. 속성 질문에서는 `설거지`와 `설`을 구분합니다.

## 1차 보류 질문과 정답의 Gemini 2차 완결 심사

게임 진행 중 사용자에게 판정 유보(`판정하기 어렵습니다`)를 반환하지 않고, 1차 `gemini-decision-2`에서 확정되지 않은 속성 질문과 정답 시도는 항상 2차 LLM(기본 `gemini-4-hydrogen`)으로 한 번 심사해 완결합니다. `TWENTYQ_DECISION_REVIEW_ENABLED`는 기본값 `true`이며 `false`를 지정하면 기동을 거부합니다. `LLM_PROVIDER=gemini`와 `LLM_PROVIDER=vertex` 모두 지원합니다.

- 직접 일치, 중복 질문, 대기 중인 정답 시도, 확정된 1차 결과에는 추가 요청이 없습니다. 정책 차단(`blocked`)과 외부 확인(`research`) 중 하나가 최상위(또는 공동 1위)이거나, 둘의 합이 0.5 이상이거나, 어느 하나가 0.25 이상이면서 `play`보다 크면 추가 요청 없이 즉시 정책 차단 또는 외부 확인 필요로 응답합니다. 확정된 형식 오류(`invalid`)도 추가 요청 없이 형식 안내로 응답합니다. 전송 오류, 잘못된 응답, 제공자 차단도 심사 대상에서 제외합니다.
- 위 보호 조건에 해당하지 않는 불확실한 입력(낮은 `play` 신뢰도, 불확실한 `invalid`, `scope == other`, 속성 질문의 동률·`other`·저신뢰 답, 확정되지 않은 모든 정답 시도)은 빠짐없이 2차 LLM으로 넘겨 완결합니다. 차단된 문항을 다른 모델로 재시도하지 않습니다.
- 2차 모델에는 원래 `input`만 전달합니다. 1차 결과·확률·정답 라벨·채팅 식별자는 전달하지 않습니다. [구조화 출력](https://aistudio.google.com/docs/structured-output)으로 `status`(`play`·`invalid`·`blocked`·`research`)와 판정(`ABSTAIN` 없음)을 받고 Rust에서 자료형과 의미를 검증합니다. 검색과 외부 도구를 쓰지 않습니다. `status`가 `invalid`·`blocked`·`research`이면 해당 안내로 응답하고, 잘못된 형식·HTTP 오류·시간 초과는 오류·시간 초과 안내(`error.generic_error` / `error.ai_timeout`)로 응답합니다.

속성 질문은 `status == play`일 때 `예`, `아마도 예`, `아마도 아니오`, `아니오` 중 하나로 즉시 확정합니다.

정답 시도는 `status == play`일 때 한 번의 생성 요청에서 동일성·명칭·범위를 각각 `ACCEPT`·`CLOSE`·`REJECT`(동일성은 `ACCEPT`·`REJECT`)로 판정합니다.

- 세 기준이 모두 `ACCEPT`이고 1차 판정에서 신뢰도 하한을 통과한 `CLOSE`/`REJECT` 표가 없을 때만 정답(`ACCEPT`)으로 정산합니다.
- 세 기준이 모두 `ACCEPT`이더라도 1차 판정에 신뢰도 하한을 통과한 `CLOSE`/`REJECT` 표가 있으면 오답 승인을 막기 위해 근접(`CLOSE`)으로 완결합니다.
- 세 기준이 만장일치 `ACCEPT`가 아니면 설정된 정족수로 합산하되, 정족수 결과가 `ACCEPT`이거나 동일성이 `ACCEPT`인 분열 조합은 승리를 주지 않고 `CLOSE`로 완결하며, 그 외에는 `CLOSE` 또는 `REJECT`로 완결합니다.

`game_runtime_judge_consensus`에는 1차 표와 심사 결과를 구분해 기록합니다. 동률·`other`인 표에는 `null`을 둡니다. 1차에서 확정된 오답(예: 확실한 거절 2표 + `other` 1표)은 `consensus.review` 없이 해당 표를 `null`로 기록하며, 2차 심사를 거친 경우 `consensus.review`에 심사 모델(`gemini-4-hydrogen` 등)과 세 판단, 원래 후보를 남깁니다. 원래 후보와 같으면 `confirmed`, 후보가 없거나 바뀌었으면 `decided`가 최종 값입니다. Gemini 판정에 임의의 신뢰도 수치를 붙이지 않습니다.

추가 심사는 질문당 최대 한 번이며 `maxOutputTokens`는 추론 수준에 따라 `low` 1,024, `medium` 4,096, `high` 8,192입니다. 1차 Decisions 요청 제한 시간은 15초, 2차 심사 제한 시간은 12초이고 작업자 전체 시간 예산도 적용합니다. 첫 호출 전에 커밋한 `model_started`를 두 요청이 공유합니다. 심사 직전에 작업 행과 게임 임대를 재확인합니다. 중단으로 결과가 불명확해지면 다음 작업자가 수동 검토 대상으로 분리하고 두 요청 모두 재전송하지 않습니다.

`twentyq_decisions_results_total`은 1차 결과를 유지합니다(`abstained`는 2차 심사로 넘긴 1차 건수). `twentyq_review_requests_total`과 `twentyq_review_results_total`은 추가 심사 수와 `confirmed`·`decided`·`invalid`·`blocked`·`research_required`·`failed`·`timeout`을 구분합니다. 생성 토큰은 `twentyq_gemini_` 또는 `twentyq_vertex_` 합계에 포함됩니다. 아래 오프라인 채점 명령은 1차 결과만 집계합니다.

## 임계값 정하기

[Google의 신뢰도 지침](https://aistudio.google.com/docs/decisions-api#confidence)에 따라 실제 사용 분포를 반영한 라벨 자료를 준비합니다. 개인정보를 제거하고 사용 허가를 받은 사례만 사용하십시오. 같은 게임에서 나온 사례는 한 묶음으로 분리해 조정용과 최종 검증용에 동시에 들어가지 않게 합니다. 분류별 혼동표, 오답 승인, 정답 누락, 정책 위반 누락, 유보 비율을 함께 확인합니다. 모델·질문·기준이 바뀌면 다시 측정합니다.

1. `TWENTYQ_DECISION_SCOPE_MIN`으로 정상 진행·거절·외부 확인 필요 여부의 하한을 정합니다.
2. `TWENTYQ_DECISION_ANSWER_MIN`은 속성, `TWENTYQ_DECISION_ACCEPT_MIN`은 정답 승인, `TWENTYQ_DECISION_VERDICT_MIN`은 근접·오답에 사용합니다.
3. 불확실한 표나 동률·`other`를 어떤 판정으로 채워도 결과가 하나로 고정되지 않으면 2차 LLM 심사로 넘깁니다(오프라인 1차 채점에서는 `abstained`로 집계). 같은 모델의 여러 기준이므로 서로 다른 모델 세 개의 결과로 해석하지 않습니다.
4. 정답과 근접 기준의 기본 정족수는 각각 2입니다. `TWENTYQ_LLM_VERIFY_ACCEPT_THRESHOLD`와 `TWENTYQ_LLM_VERIFY_CLOSE_THRESHOLD`는 1~3, `TWENTYQ_LLM_VERIFY_DISPUTE_POLICY`는 `REJECT` 또는 `CLOSE`입니다. 합의 방식을 끄거나 심사 기준 수를 3 이외로 지정하면 기동하지 않습니다.

다음 예는 합성 자료로 도구를 점검합니다. 비용 가중치의 순서는 일반 오판, 오답 승인, 정답 누락, 정책 위반 누락, 유보입니다. 이어지는 네 수씩이 각각 한 설정입니다. 예시 숫자는 운영 권장값으로 사용할 근거가 없습니다.

```sh
cargo run --locked --example evaluate_decisions -- \
  --costs 1 10 5 20 2 0.8 0.7 0.9 0.75 0.8 0.7 0.98 0.75 \
  < examples/decisions.synthetic.jsonl
cargo run --locked --example korean_decisions -- requests
```

`examples/korean_cases.jsonl`에는 한국어 속성 질문 54건과 정답 시도 22건이 있습니다. 두 중간 등급을 각각 4건, `CLOSE`를 8건 포함합니다. 로컬 차단 1건을 제외하고 요청 75건을 출력합니다. 각 줄의 `request`만 API 요청 본문이며 `id`는 로컬 대조용입니다. 두 예제 모두 네트워크를 호출하지 않습니다.

별도로 허가받아 확보한 응답을 `{"id":"…","response":{…}}` 형식으로 한 줄씩 저장한 경우 아래처럼 채점합니다. 요청에서 파생한 ID가 다르거나 중복·누락·오판이 있으면 실패합니다. 출력에는 틀린 줄 번호와 집계만 남습니다.

```sh
cargo run --locked --example korean_decisions -- score \
  "$TWENTYQ_DECISION_SCOPE_MIN" "$TWENTYQ_DECISION_ANSWER_MIN" \
  "$TWENTYQ_DECISION_ACCEPT_MIN" "$TWENTYQ_DECISION_VERDICT_MIN" \
  < private/evaluation.jsonl
```

### 같은 응답으로 임계값 비교하기

`--cases`는 승인된 비식별 평가 자료를 읽습니다. 자료 형식은 `examples/korean_cases.jsonl`과 같습니다. 후속 질문만 다시 평가하려면 앞선 문답을 `history`로 분리합니다. 기존에 판정된 네 단계 답만 허용하며, 이 문답은 채점 건수에 들어가지 않습니다. 정답 시도에는 `history`를 붙이지 않습니다.

평가 도구는 앞선 질문과 누적 문답의 양끝 공백을 제거하며 비어 있는 선행 질문은 거부합니다. 공백이 남아 있던 과거 자료는 요청 ID가 바뀔 수 있습니다. 주제의 상세 정보를 재현하려면 승인된 평가 자료에 선택 항목 `details`를 넣습니다. `summary`, `scope`, `answer_scope`, `note`는 문자열, `attributes`와 `aliases`는 문자열 배열입니다. 다른 필드와 잘못된 타입은 거부합니다. 생략하거나 빈 객체를 넣으면 기존 요청 형식을 유지합니다. 도구가 운영 DB에서 별칭을 읽어 오지 않습니다.

```json
{"category":"object","target":"의자","history":[["앉는 물건인가요?","예"]],"questions":[["모든 의자에 바퀴가 있나요?","아니오"]]}
```

```sh
cargo run --locked --example korean_decisions -- --cases private/tune.jsonl requests
cargo run --locked --example evaluate_decisions -- \
  --cases private/tune.jsonl --costs 1 10 5 20 2 \
  0.8 0.8 0.9 0.8 0.8 0.8 0.95 0.8 < private/tune-responses.jsonl
```

응답은 `score`와 같은 `id`와 `response` 형식입니다. `--cases`를 사용하면 각 응답의 ID를 현재 문항과 입력으로 다시 만든 ID와 대조합니다. 한 번 검증한 응답을 모든 후보에 사용하며, 중복·누락·불일치가 있으면 집계를 출력하지 않습니다. `--cases`가 없는 기존 `evaluate_decisions`의 합성 입력은 요청 ID를 대조할 수 없습니다. 두 채점 도구는 서버와 같은 `TWENTYQ_LLM_VERIFY_*` 환경 설정을 적용하고 결과의 `policy`에 임계값과 정족수를 표시합니다.

오답 승인과 정답 누락, 과도한 유보의 비용을 정한 뒤 조정용 자료에서 설정을 고릅니다. `wrong`에는 유보를 제외한 전체 오판이 들어갑니다. 오답 승인·정답 누락·정책 위반 누락에는 개별 비용을 추가하고 예상한 유보에는 비용을 매기지 않습니다. 최종 평가는 다른 게임으로 구성한 별도 자료에서 선택한 설정 하나로 진행합니다. 문항이 바뀌면 기존 응답을 새 ID에 붙여 쓰지 않습니다. 실패 사례만 다시 평가한 결과는 전체 정확도와 구분합니다.

## 비용과 실패 처리

[API 키 관리 지침](https://aistudio.google.com/docs/api-key)에 맞춰 서버에서만 키를 읽고 `x-goog-api-key` 헤더에 넣습니다. 키는 URL에 넣지 않습니다. Google AI Studio에서 봇 전용 서비스 계정에 연결된 인증 키를 발급하고 Generative Language API로 제한하십시오. 제한이 없는 표준 키는 거부됩니다. Vertex의 ADC와 별도로 관리하고 노출 시에는 키를 교체하십시오. 인증 키의 사용 기록은 Cloud의 서비스 계정 사용 지표에 나타나지 않으므로 별도로 프로젝트 할당량과 사용량을 확인하십시오. 요청 전 SQLite에 호출 시작을 기록합니다. Decisions는 리디렉션과 자동 재시도를 끄고, 결과가 불확실한 중단 작업은 재호출하지 않습니다. 오류·유보 시 점수와 정답 대기 시간은 유지합니다.

힌트·주제 생성과 2차 판정 심사는 기본적으로 Gemini Developer API의 `streamGenerateContent`를 사용합니다. Decisions와 같은 API 키와 HTTPS 연결 풀을 사용하며 `CHAT_MODEL`의 기본값은 `gemini-4-hydrogen`, `GEMINI_THINKING_LEVEL`의 기본값은 `low`입니다. `LLM_PROVIDER=vertex`로 지정한 경우에만 생성·2차 심사 요청에 ADC를 사용합니다. 이때 위치는 `global`이고 `VERTEX_MODEL`의 기본값은 `gemini-4-hydrogen`입니다. 두 경로 모두 리디렉션과 자동 재시도를 끄며 오류가 발생해도 제공자를 자동 전환하지 않습니다.

생성된 힌트에 정답·별칭·금지 단서가 포함되는지 검사합니다. 힌트의 첫 출력이 형식 또는 내용 검사를 통과하지 못한 경우에만 한 번 더 생성합니다. 두 번째 요청 직전에 호출 표식과 임대를 다시 확인합니다. 첫 생성, 소유권 확인, 두 번째 생성이 `LLM_TIMEOUT_SECONDS` 하나를 공유합니다. 기한이 지나면 추가 호출을 시작하지 않습니다. 모델 제한 시간 초과는 시간 초과 안내로 정산합니다. 작업 전체의 준비 기한이 먼저 끝나면 결과가 불확실한 요청으로 격리합니다.

로컬 후보가 없을 때만 주제를 생성합니다. 정상적으로 생성됐지만 금지 목록에 있거나 분류와 맞지 않는 후보에 한해 총 네 번까지 새 후보를 요청할 수 있습니다.

[Google Search 그라운딩 지침](https://cloud.google.com/vertex-ai/generative-ai/docs/grounding/grounding-with-google-search)과 [서비스 약관](https://cloud.google.com/terms/service-terms)을 고려해 이 그룹 채팅 경로에서는 Google Search를 연결하지 않습니다. `research` 판정은 외부 확인이 필요하다는 답장으로 끝냅니다. 자동 검색이나 검색 결과의 재판정은 수행하지 않습니다.
