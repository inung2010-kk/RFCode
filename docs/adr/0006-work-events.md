# ADR 0006: 작업 이벤트 — 파일 읽기·수정, 명령 실행, 시험 결과

- 상태: 제안(FORGE, 2026-12-06). ATLAS 지시: 리디자인 A의 대화 작업 표(#91 `WorkTable`)와 시험 결과 칸(#92 `TestRun`)을 가짜 데이터 대신 엔진 이벤트로 채운다.
- 기준: main c7a8e0b. ADR 0002 §4.4(tool_use/tool_result 짝 맞춤), §7(오류는 코드만), ADR 0005 §2.2(`_rf/*` 알림, `seq`).
- 범위: 엔진 → 앱 알림 1개(`_rf/work`)의 모양, 공급자 도구를 작업 종류로 바꾸는 규칙, 비밀 거르기. 화면은 SWIFT, 문구는 PIXEL.

## 1. 결정

1. 알림 이름은 `_rf/work`이고, 대화 1개의 도구 호출 1개를 `item` 1개로 나른다. ACP `session/update`의 `tool_call`은 쓰지 않는다. 줄 수·통과 수를 넣을 자리가 없어 결국 `_meta`에 우리 필드를 넣게 되고, 앱이 두 모양을 함께 읽어야 하기 때문이다.
2. 같은 `id`로 두 번 온다. 시작할 때 `state:"running"`, 끝날 때 `done` 또는 `failed`이다. 앱은 `id`로 덮어쓴다. 끝 알림이 오지 않고 턴이 끝나면(취소, 공급자 오류) 앱은 그 행을 `failed`로 그린다.
3. 앱에 나가는 문자열(`path`, `command`, 시험 `name`)은 **모두** `redact::redact`를 거친다(§4). 도구 출력 본문은 나가지 않는다. 줄 수와 통과·실패 수만 나간다.
4. 엔진이 종류를 정한다. 모르는 도구는 보내지 않는다(작업 표에 없는 종류를 앱이 추측하지 않게 한다).

## 2. 모양

```
_rf/work = { sessionId, seq, item: WorkItem }
WorkItem = { id: string,                          // 공급자의 도구 호출 id
             kind: "read" | "edit" | "run" | "test",
             state: "running" | "done" | "failed",
             path?: string,                       // read·edit
             lines?: int,                         // read, done일 때
             added?: int, removed?: int,          // edit, done일 때
             command?: string,                    // run·test
             passed?: int, failed?: int,          // test, done·failed일 때
             cases?: [{ name: string, passed: bool }] }  // test, 많아야 200개, 실행 순서
```

- `path`·`command`는 1 KiB, `cases[].name`은 256 B까지다. `redact`를 거친 **뒤** 문자 경계에서 자른다(먼저 자르면 비밀의 앞부분만 남아 거르기에 걸리지 않을 수 있다).
- `seq`는 ADR 0005 §2.2와 같은 엔진 전체 수열이다. 앱은 같은 `id`에서 받은 것보다 작은 `seq`를 버린다.
- `run`이 끝났을 때 출력이 시험 결과로 읽히면 `kind`를 `test`로 바꿔 보낸다. 앱은 같은 `id`의 `run` 행을 시험 결과 칸으로 바꾼다. `test`인데 `passed`·`failed`를 읽지 못하면 두 필드를 빼고 보낸다(#92 "No tests ran"과 구별된다).
- `failed`(state)는 도구가 오류로 끝난 경우다. 시험이 실패한 경우는 `state:"done"`에 `failed>0`이다. 시험 명령이 오류로 끝났을 때 `done`이 되는 것은 읽은 `failed`가 1 이상이라 실패한 시험이 오류를 설명할 때뿐이다. 요약이 모두 통과인데 오류로 끝났으면(뒤 단계 빌드 오류, `cargo test && false`) 개수를 실은 채 `failed`로 보낸다. 초록으로 그려지지 않게 하기 위해서다.
- `id`는 1~128 B다. 비었거나 더 길면 그 호출의 항목은 보내지 않는다. 자르면 서로 다른 두 호출이 한 행으로 합쳐질 수 있기 때문이다.

## 3. 공급자 도구 → 종류 (claude_code)

| 도구 | 종류 | 필드 |
|---|---|---|
| `Read` | read | `path`=`file_path`, `lines`=결과 줄 수 |
| `Edit`, `MultiEdit` | edit | `path`, `added`/`removed`=old·new의 앞뒤 공통 줄을 뺀 줄 수(편집마다 합산) |
| `Write` | edit | `path`, `added`=내용 줄 수, `removed`=0 (덮어쓴 옛 내용은 모른다) |
| `Bash` | run → test | `command`. 결과에서 cargo test, swift test/XCTest, pytest, jest·vitest 요약을 읽는다 |
| 그 밖 | 보내지 않음 | Glob·Grep·Task 등은 이번 범위 밖 |

- 카드 본문은 `MAX_CARD_BYTES`(4 KiB)로 잘리지만, 작업 항목은 자르기 **전** 결과 전체(한 줄 상한 `MAX_LINE_BYTES` 안)에서 읽는다. 시험 요약은 출력 끝에 있기 때문이다. 요약이 없으면 개수를 빼고 보낸다.
- codex_app_server, byok는 아직 도구 카드를 앱에 보내지 않는다(byok 에이전트 루프는 E3). 붙일 때 이 표에 행을 더한다.

## 4. 비밀 거르기 (`redact`)

표시용 필터다. 비밀 보관을 막는 장치가 아니며, 모자라게 거르기보다 많이 거르는 쪽을 택한다. 걸린 부분은 `[redacted]`로 바꾸고 나머지(구분자 포함)는 그대로 둔다.

- 이름이 비밀인 값: `KEY`·`TOKEN`·`SECRET`·`PASSWORD`·`PASSWD`·`AUTHORIZATION`·`BEARER`·`CREDENTIAL`·`COOKIE`를 (대소문자 무시) 포함하는 이름의 `NAME=v`, `NAME="v"`, `NAME= v`, `--name v`, `--name=v`, `name: v`, `name:v`, JSON `"name": "v"`, 쿼리·조각 `?token=v&...`, `#token=v`. 이름이 `=`·`:`로 끝나거나 단독 `:`·`=`가 사이에 있어도 다음 낱말을 가린다. 이름 뒤에 남은 셸 따옴표(`TOKEN=$'v'`, `TOKEN=\"v\"`, `\"api_key\": \"v\"`)도 같다. 인증 방식 낱말(`Basic`·`Bearer`·`Digest`·`Token`) 뒤의 낱말도 가린다(`Authorization: Basic v`). 비밀 이름 바로 뒤의 객체·배열(`{"token": {"a": 1, "b": "v"}}`, `{"token": ["a", "v"]}`, `TOKEN={v}:x`)은 닫힐 때까지 키를 포함한 모든 낱말을 가린다. 안쪽 `{`·`[`의 깊이를 세고, 닫힌 뒤의 낱말은 원래 규칙으로 돌아간다. 문자열 안(`"…"`, `'…'`, 셸 낱말 속 `\"…\"`)의 `}`·`]`는 세지 않는다(`{"token": {"a": "}", "b": "v"}}`의 `v`도 가린다). 문자열 안의 `{`·`[`는 센다: 일찍 닫히는 일은 없고 늦게 닫히거나 안 닫힐 뿐이다(과잉 마스킹). 가린 낱말이 다시 비밀 이름이면 다음 낱말도 가린다(`--api-key KEY v`).
- 비밀 플래그: 낱말 `AUTH`·`PASS`·`PWD`·`PW`를 가진 긴 플래그(`--auth v`, `--pass v`, `--pwd=v`, `--pass-in v`)의 값. `-u`·`--user`·`--proxy-user`·`-U` 뒤(또는 `--user=`) `user:pass`의 `pass`.
- 처리 시간은 입력 길이에 비례한다(1 MiB 입력 1초 안, 시험으로 확인).
- 알려진 형식: `sk-`, `ghp_`, `github_pat_`, `xoxb-`, `AKIA`, `AIza`, `eyJ`(JWT) 등 접두사로 시작하는 12자 이상 낱말.
- 긴 덩어리: 32자 이상이며 영문·숫자가 섞이고 `/`·`.`이 없는 낱말(16진 키, base64). 경로와 파일 이름은 `/`·`.` 때문에 걸리지 않는다.
- URL 사용자 정보: `scheme://user:pass@host`의 `user:pass`.

## 5. 시험

- `tests/redact.rs`: 위 네 경우를 경로·명령 인자·시험 이름 각각에 넣고 합성 값이 출력에 남지 않는지, 평범한 경로·명령은 바뀌지 않는지 본다. 값은 모두 합성이다.
- `tests/claude_code_work.rs`(PR B): 기록된 tool_use/tool_result로 `_rf/work` 순서·필드·`kind` 전환을 보고, 비밀이 섞인 `file_path`·`command`·시험 이름이 알림 JSON 어디에도 남지 않는지 본다.

## 6. 작업 나누기

1. PR A(이 문서 + `redact` + 시험): FORGE.
2. PR B(`claude_code::work` 변환, 디코더가 `Event::Work`를 `Tool`/`ToolResult` 바로 뒤에 낸다): FORGE. `Event::Work`를 `{sessionId, seq, item}`으로 감싸 `_rf/work`로 보내는 것은 claude_code 턴이 `session/prompt`에 연결될 때(Opener) 그 자리에서 한다.
3. 앱: `_rf/work`를 `WorkTableModel`·`TestRunModel`로 바꾸기: SWIFT.

## 7. 위험·미확인

- 거르기는 형식 기반이라 짧고 평범하게 생긴 비밀(예: 8자 비밀번호를 위치 인자로 넘긴 경우)은 놓칠 수 있다. 출력 본문을 보내지 않는 것이 1차 방어다.
- 다음 형태는 가리지 못한다(LOW, 표시 1 KiB·출력 본문 미전송으로 완화). 짧은 플래그 `-p v`·`-p<pw>`·`-k v`·`-N v`: 도구마다 뜻이 달라(`cargo test -p 패키지`) 가리면 평범한 명령이 망가진다. 바깥 이름이 비밀 이름이 아닌 객체(`{"auth": {"a": "v"}}`: `auth`는 `--auth` 플래그로만 비밀로 본다). 위치 인자로만 넘긴 짧은 비밀. `-u admin: v`(콜론 뒤 공백). `--token --x v`처럼 비밀 플래그 바로 뒤에 다른 플래그가 오는 경우.
- 한 객체 안에서 `\"`와 `"`가 섞이면 첫 따옴표 형태만 문자열 경계로 보므로, 다른 형태 문자열 속 `}`·`]`에서 객체가 일찍 닫혀 뒤의 값이 남을 수 있다(`{"token": {"a": \"}\", "b": "v"}}`의 `v`). 정상 JSON이나 셸 낱말에서는 섞이지 않으며, 직전 main과 같은 동작이다.
- 마스킹 규칙은 덜 가리는 쪽으로 바꾸지 않는다. 바꿀 때는 직전 main과 새 코드에 같은 무작위 입력(비밀 이름·괄호·구분자 조합 수백만 개)을 넣어, 새 코드가 더 많이 남기는 입력이 0개인지 비교한다.
- 과잉 마스킹(표시만 영향, 안전한 쪽): 비밀 이름 뒤 `{`·`[`가 닫히지 않으면(짝 없는 여는 괄호, 문자열 속 `{`, 따옴표 짝이 맞지 않는 입력) 다음 줄을 포함해 입력 끝(64 KiB)까지 모두 가린다. 비밀 이름 뒤 객체 안의 키(`{"token": {"[redacted]": [redacted]}}`). `-u`는 명령을 가리지 않으므로 `docker run -u 1000:1000`, `chown -u root:wheel`의 `:` 뒤도 가린다. `--pass-through`, `--pw-check`처럼 `PASS`·`PW` 낱말을 가진 플래그의 값도 가린다.
- `redact`는 입력의 앞 64 KiB만 읽고 돌려준다(시간·메모리 상한). URL 사용자 정보는 재귀 없이 반복문으로 처리해 입력이 스택을 키우지 않는다.
- 시험 요약 형식은 도구 버전마다 다를 수 있다. 읽지 못하면 개수 없이 보낸다(틀린 숫자보다 낫다).

## 8. 앱 구독 계약 (SWIFT용, #91 `WorkTable`·#92 `TestRun`)

현재 상태(main 8b9f52f): 엔진은 `Event::Work`를 디코더에서 만들지만 **아직 `_rf/work`로 내보내지 않는다**. claude_code 턴이 `session/prompt`에 연결되는 Opener PR에서 내보낸다. 앱은 지금 붙여도 된다. 그 전에는 알림이 오지 않을 뿐이다. 모르는 알림은 전송 계층(`IncomingNotification`)이 세기만 하고 버리므로 붙이는 순서는 상관없다.

- 이름과 모양: 메서드 `_rf/work`, 요청 아님(id 없음, 응답 없음). `params = { sessionId: string, seq: int, item: WorkItem }`(§2). 필드 이름은 §2 그대로이며 camelCase가 아니다(`passed`, `failed`, `cases`, `added`, `removed`, `lines`, `path`, `command`).
- 없는 필드: 선택 필드는 값이 없으면 키 자체가 없다(`null`이 아님). 앱은 키가 없는 경우를 "모름"으로 그린다(0이 아님).
- 알 수 없는 값: 모르는 `kind`·`state` 값이나 모르는 키가 오면 그 키를 무시하고, 모르는 `kind`인 항목은 그리지 않는다. 엔진은 앞으로 종류를 더할 수 있다.
- 순서 보장
  1. 엔진은 stdout 한 줄씩 순서대로 쓴다. 같은 `id`의 `running`은 그 `id`의 끝 알림(`done`/`failed`)보다 먼저 간다.
  2. 같은 대화의 항목은 도구 호출 순서대로 처음 나타난다. 표의 행 순서는 처음 받은 순서로 정한다(뒤 알림이 행을 옮기지 않는다).
  3. `_rf/work`는 같은 도구의 `session/update`(tool_call 카드) **바로 뒤**에 간다. 두 알림을 묶는 키는 없다(카드와 행은 따로 그린다).
  4. `seq`는 엔진 프로세스 안에서 늘어나기만 한다. 앱은 같은 `(sessionId, id)`에서 이미 받은 것 이하의 `seq`를 버린다. 엔진이 다시 시작하면 그 대화의 진행 중 행은 `failed`로 그린다.
  5. 끝 알림 없이 그 대화의 `session/prompt` 응답(어떤 `stopReason`이든)이나 오류가 오면 남은 `running` 행은 `failed`로 그린다.
- 위 순서 2·3·4(`seq` 단조 증가, `session/update` 바로 뒤)는 내보내는 Opener PR이 지킬 약속이며 그 PR의 시험으로 확인한다. 지금 코드에서 근거는 디코더가 같은 블록에서 `Tool`/`ToolResult` 다음에 `Work`를 낸다는 것까지다.
- 상한(엔진이 지킨다, 앱은 넘는 값을 받으면 잘라 그린다)

| 필드 | 상한 |
|---|---|
| `id` | 1~128 B, 넘으면 항목을 보내지 않음 |
| `path`, `command` | 1 KiB(UTF-8, 문자 경계) |
| `cases` | 200개, `cases[].name` 256 B |
| 알림 한 줄 | 전송 상한 8 MiB(`Limits.maxLineBytes`) 안. 위 상한으로 실제로는 약 60 KiB 이하 |

- 개수: `passed`·`failed`는 **전체** 개수이고 `cases`는 앞 200개까지만 담긴다. 앱의 `TestRunModel`은 지금 개수를 `cases`에서 세므로, 200개를 넘는 실행이나 이름을 읽지 못한 실행(개수만 있음)을 위해 개수를 따로 받도록 바꿔야 한다. `passed`·`failed`가 없으면 개수를 모르는 것이다("No tests ran"과 다르다).
- 비밀값: 엔진이 내보내기 전에 `path`·`command`·`cases[].name`을 `redact`한다(§4). `id`는 공급자가 만든 도구 id라 거르지 않는다. 가려진 자리는 정확히 `[redacted]`다. 앱은 이 문자열을 다시 거르지 않아도 되며, 로그에 남길 때는 기존 `Redacted` 규칙을 따른다. 출력 본문은 오지 않는다.
- 앱 모델과 다른 점(SWIFT가 정할 것)
  - `WorkItem.id`는 지금 `Int`다. 엔진 `id`는 문자열이므로 `(sessionId, id)`를 키로 쓴다.
  - `WorkItem.Action`은 `read`·`edited`만 있다. `run` 행을 표에 넣을지는 화면 결정(PIXEL)이고, 넣지 않으면 `run` 항목은 버리고 `test`로 바뀐 항목만 `TestRun` 칸으로 보낸다.
  - `fileCount`는 `path`로 센다. 잘리거나 가려진 경로 두 개가 같아지면 한 파일로 셀 수 있다(드묾, 표시만 영향).
- 시험 데이터: `engine-rust/tests/claude_code_work.rs`의 기록 입력과 기대 JSON을 앱 시험 픽스처로 쓸 수 있다(합성 값).
