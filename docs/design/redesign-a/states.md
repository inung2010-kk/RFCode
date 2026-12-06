# 리디자인 A · 시안에 없는 상태 (빈 상태 · 오류 · 잠김)

PIXEL, 2026-12-06, RF Code main b85c3f0 기준(GUARD CR 6210741434 반영 때 main 5e610c4 카탈로그와 대조). README 7장 3번째 줄("화면 밖 상태는 시안에 없어 기존 스펙을 그대로 둡니다")을 구체화한 문서입니다.

- **배치는 바꾸지 않습니다.** 위치는 현재 main 배치(사이드바 · 가운데 열 · 작업 영역 · 상태줄)를 기준으로 적었습니다. L1–L6은 대표님이 승인했으므로, 구현에서는 "가운데 열"을 "사이드바 세션 목록"으로 읽습니다.
- 재질과 색은 README 2·3장을 따릅니다. 빈 상태·오류 블록은 모두 불투명이고 새 토큰은 없습니다.
- 근거: SPEC-r2 2장(점 규칙) · 3장(빈 상태) · 5장(오류 표) · 13b(Claude Code), SPEC-r2-chatgpt-status 2장(잠김), ADR 0005 5.2–5.4(잠금, 시험 L1·L4).
- 목업의 연결 카드 1·2번 설명은 자리 표시용 근사 문구입니다. 실제 문구는 KO-2를 따릅니다.
- 목업은 `states.html?theme=light|dark&lang=en|ko`, 캡처는 `shots/states-{light,dark}-{en,ko}.png` 4장입니다. headless Chrome으로만 찍었고 창은 띄우지 않았습니다.
- 문구 표의 "기존"은 `Localizable.xcstrings`에 이미 있는 문자열이고, "새로"는 이 문서가 제안하는 문자열입니다.

## 공통 규칙

1. 점은 ok/warn/err 세 가지뿐입니다. 연결 없음에는 점을 그리지 않고 점 자리도 비웁니다. 잠김은 점 대신 같은 자리에 `lock.fill`(ink2)을 둡니다(4-1). 자물쇠는 상태 점이 아니므로 ok/warn/err 규칙과 겹치지 않습니다.
2. 빈 상태는 시스템 `ContentUnavailableView`(아이콘 · 제목 · 설명 · 단추 1개)를 씁니다. 설명은 ink2입니다.
3. 오류는 고정 문구만 씁니다. 엔진 원문, 오류 코드(`connection_locked`, `release_gate` 등), 종료 코드, stderr, 경로의 실명은 보여 주지 않습니다.
4. 오류 블록에는 데이터가 남아 있다는 문장을 함께 둡니다.
5. 과장 표현, RF 구독·RF API를 떠올리게 하는 문구는 쓰지 않습니다.

## 1. 세션 없음

| 상황 | 위치 | 아이콘 | 제목 en / ko | 설명 en / ko | 단추 |
|---|---|---|---|---|---|
| 폴더 없음(참고, 기존 유지) | 작업 영역 중앙 | `folder` | Open a Folder to Start / 시작하려면 폴더를 여세요 (기존) | RF Code works inside a folder you trust. / RF Code는 신뢰한 폴더 안에서만 작업합니다. (기존, #105·#108) | Open Folder… / 폴더 열기… ⌘O |
| 폴더에 세션 0개 | 가운데 열 중앙 | `bubble.left.and.bubble.right` | No Sessions / 세션 없음 (기존) | Start a new session, or pick one from the list. / 새 세션을 시작하거나 목록에서 고르세요. (기존) | New Session / 새 세션 ⌘N (기존) |
| 세션이 있지만 고르지 않음 | 작업 영역 중앙 | 같음 | No Session Selected / 선택된 세션 없음 (기존) | 같음 | 없음(가운데 열에 단추가 이미 있음) |

- 세션이 0개여도 연결이 없으면 [새 세션]은 누를 수 있습니다. 첫 메시지를 보낼 때 2장의 인라인 안내가 나옵니다. 이유: 세션을 만드는 일과 모델 호출은 별개이고, 여기서 막으면 사용자가 원인을 알기 어렵습니다.
- VoiceOver: "세션 없음. 새 세션을 시작하거나 목록에서 고르세요. 새 세션, 단추".

## 2. 연결 없음

| 위치 | 표시 | en | ko | 단추 |
|---|---|---|---|---|
| 상태줄 연결 칸 | 점 없음, ink2 | No Connection | 연결 없음 (기존) | 누르면 설정 > 연결 |
| 사이드바 아래 연결 행 | 점 없음, ink2 | Not Connected | 연결 안 됨 (기존) | Connect… / 연결… (새로) |
| 대화 열, 메시지를 보냈을 때 | 인라인 블록(err 아이콘, `raise` 바탕) | Connect RF Code to a model to send messages. Your message is kept. | 메시지를 보내려면 RF Code를 모델에 연결하세요. 보낸 메시지는 남아 있습니다. (새로) | Connect… / 연결…(기본) |
| 모델 선택 칸 | 비활성 | Model selection will be available after connecting a provider. | 공급자를 연결하면 모델을 고를 수 있습니다. (기존, #105) | — |

- 연결 없음은 오류가 아니므로 err 점을 쓰지 않습니다. 인라인 블록의 아이콘만 err 색입니다(SPEC-r2 5장 `no_connection`).
- [연결…]은 첫 연결 시트(연결 방식 3종)를 엽니다. 미리 고른 방식과 추천 표시는 없습니다.

## 3. 엔진 오류

| 상태 | 위치 | 점 | 제목 en / ko | 설명 en / ko | 단추 |
|---|---|---|---|---|---|
| 엔진 멈춤 | 작업 영역 위 배너, 입력창 비활성 | err | RF Code’s engine stopped unexpectedly. / RF Code 엔진이 예기치 않게 멈췄습니다. (기존) | Your sessions are saved. Restart the engine to continue. / 세션은 저장되어 있습니다. 엔진을 다시 시작하면 이어서 할 수 있습니다. (기존) | Report Issue… / 문제 신고…(기존, EngineHalt와 같은 키), Restart Engine / 엔진 다시 시작(기본, 기존) |
| 다시 시작 중 | 같은 배너, 입력창 비활성 | warn | Restarting the engine… / 엔진을 다시 시작하는 중… (기존) | — | 없음 |
| 상태줄 | 연결 칸 | err | Engine stopped / 엔진 멈춤 (기존) | — | — |
| 엔진이 필요한 설정 칸 | 칸 아래 안내 한 줄 | — | Unavailable until the engine restarts. / 엔진이 다시 시작될 때까지 쓸 수 없습니다. (기존, #105) | — | — |

- 배너는 불투명 `raise` 바탕 + err 아이콘입니다. toast나 떠 있는 유리는 쓰지 않습니다.
- 다시 시작에 실패하면 "엔진 멈춤"으로 돌아갑니다. 자동 재시도는 하지 않습니다.
- [문제 신고…]는 진단 정보를 사용자가 확인한 뒤에만 보냅니다(기존 흐름). 이 문서는 문구만 다룹니다.
- 공급자 쪽 오류(5xx, 키 거부, 연결 불가)는 SPEC-r2 5장 표 그대로입니다. 바꾸지 않습니다.

## 4. Claude Code: 잠김과 미설치

판정 순서는 **잠김 → 미설치 → 오래된 버전 → 감지됨**입니다. 잠겨 있으면 엔진이 Claude Code를 찾지도 실행하지도 않습니다(ADR 0005 시험 L1: 가짜 `claude` 실행 0회). 그래서 잠김 동안에는 미설치 화면이 나오지 않습니다.

### 4-1. 잠김 (GATES 통과 전, release 빌드)

| 위치 | 표시 |
|---|---|
| 첫 연결 시트와 설정 > 연결 방식의 3번째 카드 | **비활성 카드**. 카드 크기와 순서는 다른 두 카드와 같습니다. 이름 "Installed Claude Code / 설치된 Claude Code"(기존), 점 자리에 `lock.fill`(ink2), 배지 "Not Available / 사용할 수 없음", 설명 "Not available until the Claude Code engine passes its release checks. / 출시 점검을 마칠 때까지 Claude Code 연결은 쓸 수 없습니다."(둘 다 기존) |
| 상호작용 | 선택 불가, 포커스는 받되 Space/Return은 무시, [계속]은 활성화되지 않음. 단추·링크 없음 |
| 상태줄·사이드바 | 표시하지 않음 |
| 저장된 활성 연결이 claude_code인 채로 release 엔진이 시작될 때 | 엔진이 `state = none`을 돌려주므로 2장 "연결 없음"으로 보입니다. 별도 경고는 없습니다(ADR 0005 L1b, L4) |

- 카드 전체를 `opacity`로 흐리게 하지 않습니다. 글자는 ink2로 4.5:1 이상을 지키고(README 2장 계산값), 비활성은 자물쇠와 배지로 알립니다.
- VoiceOver: "설치된 Claude Code, 사용할 수 없음, 흐리게 표시됨. 출시 점검을 마칠 때까지 Claude Code 연결은 쓸 수 없습니다."
- 출시 점검이 무엇인지, 언제 풀리는지는 쓰지 않습니다. 날짜 약속처럼 읽히기 때문입니다.
- ChatGPT 요금제 잠김은 SPEC-r2-chatgpt-status 2장의 한 행 안내를 그대로 씁니다.

### 4-2. 미설치 (GATES 통과 뒤, SPEC-r2 13b `claude-missing`)

| 요소 | en | ko |
|---|---|---|
| 제목 | Claude Code Not Found (새로) | Claude Code를 찾지 못함 (새로) |
| 설명 | RF Code couldn’t find Claude Code on this Mac. Install it, then check again. (새로) | 이 Mac에서 Claude Code를 찾지 못했습니다. 설치한 뒤 다시 확인하세요. (새로) |
| 보조 | RF Code doesn’t read or copy Claude Code’s settings or credentials. (새로) | RF Code는 Claude Code 설정이나 자격 증명을 읽거나 복사하지 않습니다. (새로, 온보딩 기존 문장과 같은 뜻) |
| 단추 | How to Install Claude Code ↗ / Check Again(기본) (새로) | Claude Code 설치 안내 ↗ / 다시 확인(기본) (새로) |
| [연결] | 비활성 | 비활성 |

- 설치 안내는 외부 브라우저로 공식 페이지를 엽니다(주소는 ADR 0002 확정 값). 앱 안에서 설치하거나 내려받지 않습니다.
- 구독·요금제·로그인·Claude용 키 입력 문구는 넣지 않습니다(SPEC-r2 13b 문구 규칙).

## 5. 구현 메모

- 문자열: 위 표에서 "새로"로 표시한 것만 추가합니다. en·ko 모두 7개뿐입니다: 인라인 연결 안내 1, Connect… 1, 미설치 5(제목, 설명, 보조, How to Install Claude Code ↗, Check Again). (기존)으로 표시한 키는 검수를 마친 값이므로 다시 넣거나 덮어쓰지 않습니다. 엔진 멈춤 배너의 신고 단추는 새 키를 만들지 않고 기존 `Report Issue…`를 씁니다. 이 문서가 병합된 뒤 SWIFT가 `Localizable.xcstrings`에 넣습니다.
- 시험(창 없이): 잠김이면 Claude Code 카드 선택 불가(ADR 0005 L4)와 엔진의 탐지·실행 0회(ADR 0005 L1, 엔진 시험), 연결 없음에 err 점 0개, 엔진 멈춤에 입력창 비활성.

## 6. 확인하지 않은 것

- 실제 유리 사이드바 위 비활성 카드와 배지의 대비. 목업은 근사치입니다.
- [문제 신고…]가 보내는 내용과 창. 기존 흐름 그대로라고 가정했습니다.
- Claude Code 설치 안내의 공식 주소(ADR 0002 확정 값)
