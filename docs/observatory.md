# 장소 질문의 범위와 천문대 평가 사례

‘그 지역에 있는가’라는 질문의 답은 정답이 장소 유형인지 특정 장소인지에 따라 달라집니다.
[관측한 20개 문답](../tests/fixtures/observatory.json)에서는 이 구분이 없어, 해당 지역에 실제 천문대가 있는 질문 일곱 개(Q2·3·4·6·15·16·18)에 모두 ‘아니오’라고 답했습니다.
원인 분석과 변경 전후 측정은 [당시 기록](https://github.com/park285/twentyq-bot-rs/blob/930866916aadce42a40541e3019c3245a5cae2f8/docs/observatory.md)에 있습니다.

## 판정 경로

[출제 목록](../assets/topics/place.json)과 [이전 주제 목록](../assets/topic-archive.json)은 장소 유형과 특정 장소를 구분합니다.
[장소 지침](../src/game/place_rules.txt)은 유형이면 해당 지역에 실제 사례가 하나 이상 있는지, 특정 장소이면 그 대상의 실제 위치를 판단하도록 합니다.
지역별 정답표는 두지 않습니다.
[판정 기준과 예외](decisions.md#장소-질문의-범위)는 1차와 2차에 공통으로 적용합니다.

장소에 관한 사실은 앞선 답에 기대지 않고 현재 질문의 범위에서 다시 판단합니다.
반면 ‘앞에서 예라고 답한 지역’은 해당 게임의 답변 기록을 가리킵니다.
이런 질문을 구분할 수 있도록 답변 이력이 다르면 요청 ID도 달라집니다.

## 재현과 평가

```sh
cargo test --offline --locked --lib -- observatory place
umask 077
mkdir -p private
cat examples/observatory_cases.jsonl examples/place_cases.jsonl examples/place_history_cases.jsonl > private/place-eval.jsonl
cargo run --offline --locked --example korean_decisions -- --cases private/place-eval.jsonl requests
```

[로컬 E2E](../src/runtime/tests/replay/capture.rs)는 원 대화의 20개 질문과 답을 그대로 사용합니다.
참가자 배정·모델·확률·심사 경로는 합성 값입니다.
같은 1차 신뢰도 0.81에서 하한 0.8인 문항은 바로 확정하고 Q18은 당시 하한을 0.9로 가정해 2차로 넘깁니다.
게임 도중 범위 하한도 0.75에서 0.8로 바꿔 문항별 이력을 검증합니다.
2차가 틀린 답을 확정해도 정상적으로 재생돼야 합니다.

- [천문대 19문항](../examples/observatory_cases.jsonl)은 문제의 7문항을 이력 없이 한 번, 실제 앞선 문답을 붙여 한 번씩 확인하고 한정·부정 표현과 개별 천문대를 대조합니다.
  일반 천문대 17문항에는 게임에 표시하는 ‘공간·시설·건축’ 단서가 포함됩니다.
  이 단서를 추가하기 전의 요청 ID와 응답은 그대로 재사용할 수 없습니다.
- [다른 장소 22문항](../examples/place_cases.jsonl)은 여러 지역에 걸친 지형, 복제품, 논리합과 논리곱, 일반적인 경향 등을 다룹니다.
- [이전 답 참조 2문항](../examples/place_history_cases.jsonl)은 질문이 같아도 앞서 어느 지역에 ‘예’라고 했는지에 따라 정답이 달라집니다.

위 명령은 외부 모델을 호출하지 않습니다.
이전 문답의 관측값과 현재 질문의 기대 답은 따로 관리합니다.
승인된 응답 파일이 있으면 [채점 절차](decisions.md#임계값-정하기)에 따라 요청 ID를 대조합니다.
[실패한 질문 재생](replay.md#실패한-속성-질문-재생)에서는 시간 초과와 오답을 구별합니다.
