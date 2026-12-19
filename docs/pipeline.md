# 후보 단계 추적: `ach pipeline`

새로 들어온 후보가 **수집 → 검증 → 중복 확인 → 제작 → 제출 기록** 중 어디까지 갔는지 한 번에 본다. 읽기만 하는 명령이라 레지스트리·제출 기록부를 바꾸지 않고, 제출을 하지도 않는다. 계약은 [CONTRACT.md 17절](CONTRACT.md#17-후보-단계-추적ach-pipeline).

## 사용법

```bash
bin/ach pipeline                      # 진행 중인 후보 전부(끝난 상태는 뺀다), 마감 순
bin/ach pipeline --all                # 끝난 후보(closed·rejected·skipped·duplicate)까지
bin/ach pipeline --stage verify       # 지금 검증 단계에 있는 후보만
bin/ach pipeline --status conflict --all   # 제출 기록부·Notion 트래커와 겹치는 후보
bin/ach pipeline --id wevity-111674   # 한 후보의 단계별 근거와 상태 이력
bin/ach pipeline --notion /path/to/snapshot.json   # 다른 위치의 Notion 스냅샷
bin/ach --json pipeline               # 에이전트용 JSON
```

`--stage`: `collect`, `verify`, `dedupe`, `produce`, `submit`. `--status`: `done`, `waiting`, `active`, `stopped`, `conflict`, `pending`.

## 화면 읽기

```text
후보 302건 · 수집 0 → 검증 277 (대기 277) → 중복 확인 23 (완료 23) → 제작 2 (진행 2) → 제출 기록 0
Notion 트래커 스냅샷 없음: 중복 확인은 제출 기록부만 봤다
표시: ● 완료 ◐ 진행 ○ 대기 ! 중복 의심 ✗ 멈춤 · 전 (수집·검증·중복·제작·제출)
thinkcontest-113462 ●●●◐· 제작 진행   2026 LangChain Personal Agent Hackathon — 진행 중 · 점수 plan 76/90 · <org>/<repo>
```

- 첫 줄은 깔때기다. 후보마다 **현재 단계** 하나에 센다. 막 수집된 후보는 "검증 대기"로 센다(수집은 항상 끝나 있으므로).
- 기호 다섯 개는 순서대로 수집·검증·중복 확인·제작·제출 기록이다.
- 줄 끝은 현재 단계의 근거다: 게이트 판정·마감·AI 허용·자격 제한, 중복 일치, 최근 점수와 저장소, 제출 증빙 유무.

`--id`는 다섯 단계 각각의 근거와 `history`를 단계별로 묶은 이력을 보여 준다.

## 단계별 판정

| 단계 | 완료 | 대기·진행 | 멈춤 |
|---|---|---|---|
| 수집 | 항상 | — | — |
| 검증 | 게이트 `pass` | `discovered`(게이트 대기, 마감 지남 표시), `hold`(보류 사유) | `rejected`(탈락 사유), 게이트 전 `skipped` |
| 중복 확인 | 기록부·Notion에 일치 없음 | — | `duplicate` |
| 제작 | `awaiting_approval` 이후 | `routed`(실행 대기), `running`(진행), `plan_review`(계획 검수 대기) | 제작 중 `skipped` |
| 제출 기록 | `submitted`·`closed`(방법·증빙 유무·기록부 여부·결과) | `awaiting_approval`(승인 여부) | 승인 대기 중 `skipped` |

중복 확인에서 일치가 나오면 `!`(중복 의심)이다. 제작 전 후보는 현재 단계가 "중복 확인 중복 의심"이 되고, 이미 멈춘 후보는 멈춘 단계를 현재 단계로 두되 `!` 표시는 남긴다. 제출 기록 단계는 **이미 기록된 제출의 상태와 증빙**만 보여 준다. 제출 자체는 지금처럼 사람 승인(`ach approve`) 뒤 `ach submit`으로만 기록된다.

## Notion 트래커 스냅샷

하네스는 Notion에 접속하지 않는다. Notion 커넥터가 있는 에이전트가 「공모전 현황 트래커」 페이지를 읽어 `data/notion-tracker.json`(git 제외)에 공모전마다 한 행을 쓴다.

```json
{
  "exported_at": "2026-12-19T15:00+09:00",
  "source": "Notion 공모전 현황 트래커",
  "items": [
    {"title": "제3회 우리동네 숏폼 공모전", "url": "https://공식-공고-주소", "status": "제출 완료", "date": "2026-12-10"}
  ]
}
```

- `title`만 필수다. `url`이 있으면 URL 키로도 맞춘다. `status`는 트래커의 상태 표기를 그대로 적는다(`제출 완료`, `탈락`, `진행 중` 등).
- 맞추는 규칙은 제출 기록부와 같다: URL 키가 같거나, 제목이 비슷하고 연도·회차가 같다.
- 이름·연락처·접수 번호 같은 개인정보는 넣지 않는다. 스냅샷은 대조용 제목 목록이다.
- 파일이 없으면 기록부만 대조하고 출력 둘째 줄에 그렇게 적는다. 형식이 틀리면(`title`이 빈 행 포함) 명령이 거절한다.

에이전트에게 맡길 때 예: "Notion 「공모전 현황 트래커」에서 공모전 이름·공식 URL·상태만 뽑아 `data/notion-tracker.json`을 `docs/pipeline.md` 형식으로 다시 써 줘. 개인정보는 빼고."
