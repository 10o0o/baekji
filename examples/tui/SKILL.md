---
name: tui
description: 대화형 터미널, REPL(python3/psql/gdb), TUI 앱을 격리된 워크스페이스 tmux 세션(`bkj-tui`)으로 제어합니다.
---

# `tui` Skill (`bkj-tui`)

항상 상대 경로(`./examples/tui/bkj-tui`)가 아니라 PATH에 등록된 **`bkj-tui`** 명령으로 호출하세요(`permissions.yaml` 접두사 매칭 유지). 모든 세션은 워크스페이스 전용 소켓(`.baekji/tmp/tmux.sock`)과 `-f /dev/null`로 격리되어 개인 `tmux`와 간섭하지 않습니다.

## 기본 워크플로우
1. **세션 시작**: `bkj-tui start <name> [--cols 120] [--rows 36] -- <cmd...>`로 REPL(`python3 -i`, `psql`, `gdb`)이나 TUI를 띄웁니다.
2. **대기 & 화면 확인**: `sleep` 폴링 대신 `bkj-tui wait <name> '<regex>' [timeout_ms]`(기본 5000ms, 최대 30000ms)로 프롬프트 출현을 기다리거나 `bkj-tui snap <name> [--lines N]`으로 화면과 커서를 읽습니다.
3. **입력 전송**:
   - 일반 텍스트: `bkj-tui send <name> '<text>' [--no-enter]` (`send-keys -l` 리터럴 전송)
   - 특수키: `bkj-tui keys <name> Enter|C-c|Escape|Tab|Up|Down`
4. **정리**: 작업이 끝나면 반드시 `bkj-tui stop <name>`으로 세션을 종료합니다(`bkj-tui list`로 잔여 세션 확인).

## 필수 안전 규칙
- **비밀 입력 금지 (HITL)**: 비밀번호, 토큰, OTP/2FA, SSH passphrase 입력 프롬프트가 보이면 `bkj-tui send`로 직접 입력하지 말고 즉시 멈춰 사용자에게 처리를 요청하세요.
