# 질문과 정답 판정

[Gemini Decisions API 가이드](https://aistudio.google.com/docs/decisions-api#best-practices)와 [REST 계약](https://aistudio.google.com/api-reference/decisions/create-decision)을 기준으로 `gemini-decision-1`에 `POST /v1beta/decisions`를 보냅니다. 요청당 하나의 공유 입력과 독립적으로 답할 수 있는 `choice` 질문을 사용합니다. 응답의 자연어를 해석해 점수를 결정하는 경로는 없습니다.

| 입력 | 독립 질문 | 게임의 처리 |
|---|---|---|
| 속성 질문 | `scope`와 `answer` | 진행 가능 여부를 먼저 확인하고, 진행할 수 있으면 네 단계 답변 중 하나를 사용 |
| 정답 시도 | `scope`와 `identity`, `alias`, `boundary` | 엄격한 동일성·통용 별칭·의미 범위를 한 번에 평가. 각 판단을 통과한 뒤 정족수 적용 |
| 명백히 일치하는 정답 | 로컬 문자열 비교 | 호환 문자·대소문자·공백과 명확한 질문 어미만 처리. 숨은 답의 마지막 글자는 보존 |

`questions`에 고정된 질문·기준·`other`를 두고 사용자 문장은 `input` 안의 데이터로만 보냅니다. 방·사용자·발신자·메시지 ID, 인증값, 이전 사고 서명은 입력 필드에 포함하지 않습니다. 질문 본문에는 사용자가 입력한 정보가 있을 수 있습니다. 운영자는 해당 내용을 외부 서비스로 전송할 수 있는지 먼저 확인해야 합니다. 본문에서 모든 개인 정보를 제거해 주는 기능은 없습니다.

속성 질문에는 현재 주제와 허용된 상세 정보, 최근 문답 최대 40개를 순서대로 넣습니다. 최종 직렬화 크기가 240 KiB를 넘으면 오래된 문답부터 통째로 제외합니다. 정답 시도에는 과거 문답을 보내지 않습니다. 한국어·영어의 명시적인 지시문 공개 요구 일부는 로컬에서 먼저 차단합니다. 가드가 모든 표현을 포괄하지는 않습니다.

응답은 최대 32 KiB이며 JSON 중복 키, 빠지거나 추가된 질문, 잘못된 선택지와 확률, 합계·신뢰도 불일치를 거부합니다. 확률이 동률이거나 `other`인 경우와 신뢰도가 낮은 경우에는 판정을 유보합니다. `아마도 예`는 대상의 일반적인 경향을 가리킵니다. 신뢰도는 모델이 선택한 답이 맞을 확률입니다.

## 임계값 정하기

[Google의 신뢰도 지침](https://aistudio.google.com/docs/decisions-api#confidence)에 따라 실제 사용 분포를 반영한 라벨 자료를 준비합니다. 개인정보를 제거하고 사용 허가를 받은 사례만 사용하십시오. 같은 게임에서 나온 사례는 한 묶음으로 분리해 조정용과 최종 검증용에 동시에 들어가지 않게 합니다. 분류별 혼동표, 오답 승인, 정답 누락, 정책 위반 누락, 유보 비율을 함께 확인합니다. 모델·질문·기준이 바뀌면 다시 측정합니다.

1. `TWENTYQ_DECISION_SCOPE_MIN`으로 정상 진행·거절·외부 확인 필요 여부의 하한을 정합니다.
2. `TWENTYQ_DECISION_ANSWER_MIN`은 속성, `TWENTYQ_DECISION_ACCEPT_MIN`은 정답 승인, `TWENTYQ_DECISION_VERDICT_MIN`은 근접·오답에 사용합니다.
3. 세 가지 기준 중 하나라도 확신이 부족하면 유보합니다. 같은 모델의 여러 기준이므로 서로 다른 모델 세 개의 결과로 해석하지 않습니다.
4. 정답과 근접 기준의 기본 정족수는 각각 2입니다. `TWENTYQ_LLM_VERIFY_ACCEPT_THRESHOLD`와 `TWENTYQ_LLM_VERIFY_CLOSE_THRESHOLD`는 1~3, `TWENTYQ_LLM_VERIFY_DISPUTE_POLICY`는 `REJECT` 또는 `CLOSE`입니다. 합의 방식을 끄거나 심사 기준 수를 3 이외로 지정하면 기동하지 않습니다.

다음 예는 합성 자료로 도구를 점검합니다. 비용 가중치의 순서는 일반 오판, 오답 승인, 정답 누락, 정책 위반 누락, 유보입니다. 이어지는 네 수씩이 각각 한 설정입니다. 예시 숫자는 운영 권장값으로 사용할 근거가 없습니다.

```sh
cargo run --locked --example evaluate_decisions -- \
  --costs 1 10 5 20 2 0.8 0.7 0.9 0.75 0.8 0.7 0.98 0.75 \
  < examples/decisions.synthetic.jsonl
cargo run --locked --example korean_decisions -- requests
```

`examples/korean_cases.jsonl`에는 한국어 속성 질문 32건과 정답 시도 15건이 있습니다. 로컬 차단 1건을 제외하고 46개의 요청을 출력합니다. 각 줄의 `request`만 API 요청 본문이며 `id`는 로컬 대조용입니다. 두 예제는 네트워크를 호출하지 않습니다.

별도로 허가받아 확보한 응답을 `{"id":"…","response":{…}}` 형식으로 한 줄씩 저장한 경우 아래처럼 채점합니다. 요청에서 파생한 ID가 다르거나 중복·누락·오판이 있으면 실패합니다. 출력에는 틀린 줄 번호와 집계만 남습니다.

```sh
cargo run --locked --example korean_decisions -- score \
  "$TWENTYQ_DECISION_SCOPE_MIN" "$TWENTYQ_DECISION_ANSWER_MIN" \
  "$TWENTYQ_DECISION_ACCEPT_MIN" "$TWENTYQ_DECISION_VERDICT_MIN" \
  < private/evaluation.jsonl
```

## 비용과 실패 처리

[API 키 관리 지침](https://aistudio.google.com/docs/api-key)에 맞춰 서버에서만 키를 읽고 `x-goog-api-key` 헤더에 넣습니다. 키는 URL에 넣지 않습니다. Google AI Studio에서 봇 전용 서비스 계정에 연결된 인증 키를 발급하고 Generative Language API로 제한하십시오. 제한이 없는 표준 키는 거부됩니다. Vertex의 ADC와 별도로 관리하고 노출 시에는 키를 교체하십시오. 인증 키의 사용 기록은 Cloud의 서비스 계정 사용 지표에 나타나지 않으므로 별도로 프로젝트 할당량과 사용량을 확인하십시오. 요청 전 SQLite에 호출 시작을 기록합니다. Decisions는 리디렉션과 자동 재시도를 끄고, 결과가 불확실한 중단 작업은 재호출하지 않습니다. 오류·유보 시 점수와 정답 대기 시간은 유지합니다.

힌트와 주제 생성은 기본적으로 Gemini Developer API의 `streamGenerateContent`를 사용합니다. Decisions와 같은 API 키와 HTTPS 연결 풀을 사용하며 `CHAT_MODEL`의 기본값은 `gemini-3.8-flash`, `GEMINI_THINKING_LEVEL`의 기본값은 `low`입니다. `LLM_PROVIDER=vertex`로 지정한 경우에만 생성 요청에 ADC를 사용합니다. 이때 위치는 `global`이고 `VERTEX_MODEL`의 기본값은 `gemini-3.8-flash`입니다. 두 경로 모두 리디렉션과 자동 재시도를 끄며 오류가 발생해도 제공자를 자동 전환하지 않습니다.

생성된 힌트에 정답·별칭·금지 단서가 포함되는지 검사합니다. 로컬 후보가 없을 때만 주제를 생성합니다. 정상적으로 생성됐지만 금지 목록에 있거나 분류와 맞지 않는 후보에 한해 총 네 번까지 새 후보를 요청할 수 있습니다.

[Google Search 그라운딩 지침](https://cloud.google.com/vertex-ai/generative-ai/docs/grounding/grounding-with-google-search)과 [서비스 약관](https://cloud.google.com/terms/service-terms)을 고려해 이 그룹 채팅 경로에서는 Google Search를 연결하지 않습니다. `research` 판정은 외부 확인이 필요하다는 답장으로 끝냅니다. 자동 검색이나 검색 결과의 재판정은 수행하지 않습니다.
