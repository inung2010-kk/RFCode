# RF Code 내부 Free 부품 사용 계약

이 폴더는 RF Code 앱 전용이다. 독립 패키지/registry/UI kit로 배포하지 않는다.
SWIFT3는 화면 어댑터에서 아래 props에 Rust-safe 표시 값만 넣는다. raw RPC·HOME·비밀·URL 입력은 받지 않는다.
정적 스타일은 앱 진입에서 `@/vendor/chatcn/styles.css`를 한 번 import한다. Tailwind/추가 라이브러리 불필요.

- `ui/<name>`의 named export를 쓴다. props는 같은 파일의 `<Name>Props`를 참조한다.
- 본문은 string. `text` 또는 `code` 값은 없거나 빈 문자열이면 null을 반환한다.
- Markdown은 `text` 또는 string `children`. React 텍스트로만 렌더하는 제한된 renderer이며 문단·heading·목록·표·fence를 지원한다. raw HTML은 텍스트, 이미지 문법은 placeholder, math/mermaid는 텍스트/코드다. Shiki는 평문 fallback. 32,768 UTF-16 코드단위 초과 본문은 원문 무손실 평문 fallback, 4,096 UTF-16 코드단위 초과/과다 bracket 문단은 inline parsing 생략. 전체 GFM/문법 강조를 구현했다고 주장하지 않는다.
- Sources/ToolWebSearch/ToolWebFetch/Markdown/SafetyNotice/ModelStatus 링크는 `DisplayLink {handle,host,label?}`와 `onOpenLink(handle)`만. host는 Rust의 전체 host. Markdown은 실제 표시 label을 key로 하는 `links` map을 사용하며 URL 문자열을 해석/전송하지 않는다. callback은 기존 rf_link_open에만 연결한다.
- Copy는 Rust-safe 본문만. 실패 시 Copied로 표시하지 않으며 unmount/value 변경 뒤 늦은 promise는 무시한다. clipboard 불가 시 OS 텍스트 선택을 사용한다. 별도 plugin 없음.

## S1~S5 주요 인터페이스

| 부품 | 입력 및 동작 |
|---|---|
| Conversation | `children`, 실제 event/page `revision`, `visible`(기본 true). role log·aria-live off. 위로 스크롤하면 following 중단. 복귀 시 위로 올린 위치 유지. DOM 페이지/overscan 관리는 화면 소유. |
| Message | `role: user/assistant/system`, `text?`, `children?`. avatar URL 없음. |
| PromptInput | `value`, `onValueChange(text)`, `onSend(text)`, `onStop?`, `canSend`, `running?`, `disabledReason?`. 원 text 보존, IME/229/키 반복 방지. 첨부·file/drop·queue 없음. 안전 Stop은 일반 잠금과 무관하게 handler가 있으면 가능. |
| Markdown / CodeBlock | Markdown `text?`/string children, links/onOpenLink. CodeBlock `code?`, `language?`, `label?`. 코드 실행·HTML·WASM 없음. |
| AnsiOutput / Terminal | `text?`, `label?`, AnsiOutput `query?`, Terminal `visible?`. OSC payload 제거, SGR는 감사된 class만. Terminal은 AnsiOutput 한 개만 mount. Terminal Find는 읽기 전용 literal 검색이고 Follow output은 실제 사용자 위치를 보존하다 명시 클릭으로 복귀한다. 검색은 최대 200개 mark만 만들며 원문은 유지한다. |
| ToolCall | `title?`, `status?`, `text?`, 안전한 `children?`. 승인·실행·Retry callback 없음. |
| ToolBash | `command?`, `output?`, `status?`, 실제 `exitCode?`. 상태/exit code/출력 추론 없음. |
| ToolFileEdit | 실제 `files?: DisplayFile[]`, `status?`, `onSelectFile?(handle)`은 diff 이동만. |
| ToolFileRead | `source: commandActions.read`와 `pathLabel` 모두 있어야 표시. `code?`, `status?`. source/표시 DTO를 FORGE가 검증하기 전에는 source를 넣지 말 것. |
| ToolMcp | 실제 `server`, `tool`, `status?`, safe `arguments?`, `result?`, `errorText?`. result null/absent는 body 숨김, arguments null은 실제 null 표시. |
| DiffViewer | `diff?`, `pathLabel?`, `review?: false`. apply/accept/reject callback·A/R/U 키 없음. |
| ChangedFiles / FileTree | `files?: {handle,pathLabel,diff?}[]`, `onSelectFile?`. 파일 열기/scan 없음. FileTree 6개 미만·보호 path·깊이 32 초과는 flat 목록. |
| RunStatus | 실제 `status?: running/completed/failed/stopped/waiting/declined`, unknown/없음은 숨김. |
| ThinkingIndicator / StreamingCaret | `{active?,visible?,reducedMotion?}` 기본 active=false. active는 실제 Rust running, visible은 native visible+active를 전달. hook이 document visibility/focus/reduce-motion으로 추가 제한. interval/rAF 0. |
| ScrollToBottom | `detached?`, `onJump()`. 실제 클릭만 이동. |
| EmptyState | `title?`, `description?`, `onOpenFolder?`. 예시 prompt 없음. |
| SystemNotice / MessageError | 실제 safe `text?`. MessageError Retry 없음. |
| Reasoning | 실제 `summary?: readonly string[] | null`. 기본 접힘, raw reasoning/경과시간 추론 없음. |

## 확장 입력

- Questionnaire: `questions?: {handle,prompt,choices?}[]`, `onReview?`. 질문·선택지는 읽기 전용이고 native 검토 버튼만 있다. 웹 답변 상태/Skip/Submit 없음.
- ModelPicker: 항상 null. 목록 조회0, 기본 model 필드 생략은 bridge 소유.
- JsonViewer: safe `value?: DisplayJson`, `label?`; absent는 숨김, 실제 null은 null. details 기본 접힘, 편집/submit 없음.
- Trace/TraceGroup: 실제 `items?: DisplayItem[]`(rf-contract.ts). 그룹은 label+contiguous=true+5개 이상+같은 thread+승인/오류/대기 없음일 때만. 다른 경우 flat 행. collapsed 영역의 승인/오류 숨김0.
- Snippet: `showLoginGuidance?` 상태에서 고정 codex login Copy만. localStorage/storage listener0.
- MessageActions: safe `text?` Copy만. ConversationDivider: 실제 `timestampLabel?` 또는 확인된 `turnBoundary?`만.
- Task/Subagent: 실제 `childHandle?`,`label?`,`status?`,`message?`. child 없으면 null. 제목·완료율 생성0.
- AgentNotification: 실제 items `{handle,conversationHandle,label,pending}` 및 onNavigate/onDismiss. 전역 단축키·자동-dismiss·countdown·OS 알림0. 해결은 pending=false로 갱신. Enter는 포커스된 버튼의 native DOM activation만.
- ToolWebSearch: 실제 `query?`, `status?`, Rust가 확인한 `links?`만. opaque provider results를 직접 파싱하지 않는다.
- ToolWebFetch: 실제 `action: openPage`+Rust DisplayLink가 있어야 표시. 독립 fetch/HTTP 상태/본문 추정0.
- ConfirmationCard/ApprovalInbox: 실제 ReviewPreview와 onReview(handle)만. 선택지 순서 유지, final choice/native 권한을 웹에 제공하지 않는다.
- StepTimer/useChatcnElapsed: 실제 durationLabel/durationMs만, UI tick/clock 없음.

## 실행·정리 소유

53개 Free 파일을 안전한 RF 표시 subset으로 패치했다. 제거된 upstream 동작을 모두 유지했다고 주장하지 않는다.
타이머·rAF·ResizeObserver·WAAPI는 제거하여 0이다. CSS 반복은 ThinkingIndicator/StreamingCaret 두 곳만 activity gate 소유이며 styles.css에서 정적으로 선언한다.
source-manifest.json은 원 Free SHA, patch 원시 바이트 SHA, 최종 SHA를 연결한다. tools/check-vendor-provenance.py는 patch를 역적용해 원 SHA까지 대조한다. 이는 private corpus를 쓰는 G5-PRO-PUBLIC-ZERO의 대체가 아니다.

출처 검사는 검토된 checker와 인접 `tools/free-vendor-pins-v1.json`을 신뢰 경계로 사용하고, `--root` 후보 트리의 manifest를 그 고정 취득 값과 대조한다. pin 파일 자체도 checker에 고정한 SHA-256과 일치해야 하며 `--pins`로 지정해도 같은 바이트만 허용한다. 후보 트리에서 pin을 자동 생성하지 않는다. 원본 SHA·항목·snapshot·경로·URL·registry SHA·취득 시각·license SHA/URL과 RF-owned 경로 집합의 변경은 독립 취득/리뷰가 필요하다. RF patch·최종 SHA만 갱신할 때는 이 취득 pin을 그대로 유지한다. checker 자체를 후보가 바꾼 채 실행하는 것은 독립 검증이 아니므로 리뷰/게이트는 신뢰된 도구 사본을 실행한다.
