# 관리 API

모든 경로는 `/admin` 아래에 있으며 `X-API-Key`에 `ADMIN_API_KEY`를 사용합니다. 관리 응답에는 진행 중인 정답과 사용자 식별자가 포함될 수 있으므로 공개 프록시에 직접 노출하지 마십시오. 방·스레드의 세션 식별자와 사용자 전적 ID는 응답의 값을 URL 경로 한 조각으로 인코딩해 사용합니다.

관리 경로는 기본적으로 루프백 HTTP 및 루프백에 바인딩한 HTTP/3에서만 제공합니다. 외부 HTTP/3에서는 기본값이 404이며, 사설망 관리 콘솔 등에 노출해야 할 때만 `TWENTYQ_ADMIN_H3_ENABLED=true`로 명시적으로 허용할 수 있습니다. 이 옵션을 켜면 `ADMIN_AUTH_ENABLED=true`와 공백 없는 32바이트 이상의 `ADMIN_API_KEY`가 필수입니다. 작업자가 처리 중인 세션 삭제에는 409를 반환합니다. 등록한 별칭은 다음 질문부터 로컬 정답 판정, 모델 문맥과 힌트의 정답 노출 검사에 반영됩니다.

| 요청 | 용도 |
|---|---|
| `GET /ready` | 준비 상태 |
| `GET /stats`, `GET /stats/categories` | 전체 및 분류별 통계 |
| `GET /sessions`, `GET /sessions/{id}` | 활성 세션과 상세 정보 |
| `DELETE /sessions/{id}`, `POST /sessions/cleanup` | 한 세션을 초기화하거나 만료된 세션 정리. 작업자가 소유한 게임은 초기화하지 않음 |
| `GET /games`, `GET /games/{id}` | 종료 이력과 상세 정보. 목록에 `chatId` 필터 지원 |
| `GET /leaderboard`, `GET /nicknames` | 순위와 닉네임 조회 |
| `GET /users/stats`, `GET /users/{id}/stats`, `DELETE /users/{id}/stats` | 전적 목록·조회·초기화 |
| `GET /synonyms`, `POST /synonyms`, `DELETE /synonyms/{alias}` | 별칭 검색·등록·삭제. 검색어는 `q`, 등록 본문은 `canonical`과 `aliases` |
| `GET /audits`, `POST /games/{id}/audit` | 검토 이력. 본문은 `questionIndex`, `verdict`, `reason`, `adminUserId` |
| `GET /refunds`, `POST /games/{id}/refund` | 환불 기록. 본문은 `userId`, `reason`, `adminUserId` |

페이지를 제공하는 목록의 `limit` 기본값은 50, 최댓값은 100입니다. `offset`은 0부터 시작합니다. 쓰기 요청의 JSON은 최대 1 MiB입니다. 자세한 입력 제약은 [입력 검사](../src/runtime/api/input.rs)와 [통합 사례](../src/runtime/tests/api.rs)에 있습니다. 검토·환불은 기록만 남기고 외부 결제를 실행하지 않습니다.
