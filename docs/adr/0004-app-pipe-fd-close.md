# ADR 0004: 앱 쪽 파이프 fd 닫기 — 스레드 종료 확인 후 close

상태: 제안 (ARCH, 2026-12-01). 범위: `apps/macos` RFEngineKit Transport. 관련: PR #41, PR #30(GUARD CR 6112493209).

## 1. 문제

`PipeReader`와 `LineWriter`는 각자 스레드에서 fd에 read(2)·write(2)·poll(2)을 한다. `stop()`은 플래그만 세우므로 그 뒤에도 스레드가 잠시 fd 번호를 쓴다(reader는 read(2)에서 무기한, writer는 poll tick 100 ms 동안). 소유자(S2b `EngineProcess`)가 그 사이 fd를 close하면 커널이 같은 번호를 새 pipe·파일·소켓에 줄 수 있고, 옛 스레드가 그것을 읽거나 쓴다. 새 엔진의 바이트를 훔치거나 다른 파일에 JSON 줄을 쓰는 종류의 오류라 재현이 드물고 결과가 크다.

## 2. 결정: (a) 스레드 종료를 확인한 뒤 close

- 두 스레드 모두 poll(2) 100 ms tick으로 기다린다(reader에 새로 추가). `stop` 뒤 한 tick 안에 스레드가 끝난다. 엔진이 쓰지도 닫지도 않아도 마찬가지다.
- 스레드의 마지막 동작으로 `ThreadExit.markEnded()`를 부르고, `finished()`는 그것을 비동기로 기다린다(스레드를 막지 않음, 시작하지 않은 스레드는 즉시 끝난 것으로 본다).
- `JSONRPCConnection.shutdown()` = `close` + reader·writer `finished()`. **소유자는 `shutdown()`이 돌아온 뒤에만 fd를 닫는다.** 이것이 S2b `EngineProcess`의 유일한 종료 경로다.
- 연결이 `shutdown` 없이 버려지면 `deinit`이 두 스레드를 멈춘다(읽기 Task는 `weak self`). 이때 fd는 닫지 않는다(소유자 몫).

## 3. (b) dup2(/dev/null)을 택하지 않은 이유

dup2로 fd 번호를 /dev/null로 바꾸면 번호가 재사용되지 않고, 막힌 read(2)도 0(EOF)을 받아 깨어난다(2026-12-01 macOS에서 C 시험으로 확인: 다른 스레드의 막힌 read가 0을 반환). 그래도 택하지 않았다.

1. 번호를 닫지 못한다. 결국 스레드가 끝난 뒤 /dev/null 번호를 close해야 하므로 (a)의 종료 확인이 그대로 필요하다. 확인 없이 닫으면 같은 문제가 /dev/null 번호로 옮겨 갈 뿐이다.
2. 막힌 read를 깨우는 동작은 POSIX가 보장하지 않는다(위 결과는 macOS 관찰). writer의 non-blocking 설정(O_NONBLOCK은 열린 파일 설명 단위)이 /dev/null로 바뀌는 등 플랫폼 세부에 기대게 된다.
3. 스레드가 /dev/null에 "성공적으로" 쓰므로 종료 뒤 쓰기라는 버그가 조용히 가려진다. (a)는 종료 순서를 시험으로 고정할 수 있다(§4).

## 4. 시험

`ConnectionShutdownTests`: writer가 가득 찬 pipe에 막히고 reader가 대기 중인 최악 상태에서 `shutdown()`이 2초 안에 돌아오는지, 그 뒤 dup2로 같은 번호에 새 pipe를 꽂아도 옛 스레드가 1바이트도 읽거나 쓰지 않는지 본다. (close 후 재할당을 기다리는 대신 dup2로 재사용을 강제한다. 병렬 스위트가 번호를 가져가므로.) `shutdown`에서 대기를 빼는 돌연변이는 이 시험이 잡는다(로컬 확인).

## 5. 영향

- 계약 추가: `JSONRPCConnection.shutdown()`, `PipeReader.finished()`, `LineWriter.finished()`(package 범위, 앱 외부 계약 아님).
- `PipeReader`에 100 ms poll tick이 생겨 유휴 시 초당 10회 깨어난다(무시할 수준).
- 음수 fd를 받은 `PipeReader`는 즉시 `ReadFailed(EBADF)`로 끝난다.
- PR #30(62ba90a)은 비소유 reader에 dup 복사본을, 소유 경로에 deinit close를 두었다. GUARD CR 6112493209 MEDIUM-1(비소유 writer가 close 뒤 100 ms 동안 재사용 번호에 쓸 수 있음, 55회 중 6회 실패)과 요청 1("close가 reader/writer 종료를 기다리게")은 이 결정과 같다. 이 PR은 dup·`closesFD` 없이 한 경로(`shutdown` 후 소유자 close)로 해결하므로 #30을 대체한다. #30의 deinit·`weak self` 변경은 이 PR에 포함했다.
