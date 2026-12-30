# baekji (백지)

> **Simple is best.**
> 꼭 필요한 4개의 도구와 `< 1k` 프롬프트만 남긴 백지 같은 Rust 코딩 에이전트.

[English](README.md)

---

## 왜 `baekji`인가요?

**백지(白紙)** 는 아무것도 덧칠하지 않은 깨끗한 흰 종이를 뜻합니다.

요즘 코딩 에이전트들은 점점 무거워지고 있습니다. 길어지는 시스템 프롬프트, 서로 겹치는 수십 개의 도구, 복잡한 플러그인 레이어가 쌓이다 보면 어느새 모델이 코드보다 하네스 규칙을 읽는 데 더 많은 토큰과 시간을 쓰게 됩니다.

`baekji`는 반대 방향을 택했습니다. **Simple is best.**
좋은 하네스는 물감(모델)이 가장 잘 먹도록 깔아주는 얇고 깨끗한 종이여야 합니다. 켜자마자 바로 반응하고, 컨텍스트를 아끼고, 내가 쓰는 모델과 네이티브 프로토콜로 직접 통신한 뒤 조용히 뒤로 물러나는 도구입니다.

- **제대로 만든 4개의 도구:** `read`(중복 읽기 방지 + 심볼 아웃라인), 인프로세스 `grep`(`ripgrep`), 무상태 `bash`(즉시 `stdin` EOF · `&` 백그라운드 프로세스 보존 · 15초 무폴링 비동기 분리 · 통과한 테스트 출력 자동 압축), 4-pass 퍼지 `apply_patch`만 남겼습니다.
- **네이티브 와이어 직결:** 중간 래퍼 없이 OpenAI Responses(WebSocket + SSE 폴백 + Codex Lark Grammar), OpenAI Chat Completions(`reasoning_content` 보존), Anthropic Messages(프롬프트 캐시 브레이크포인트)와 직접 대화합니다.
- **터미널에서 바로 편한 TUI:** 스트리밍 중에도 깨지지 않는 실시간 표 렌더링, 클립보드 이미지 인라인 붙여넣기(`Alt+V` / `Ctrl+V` → `[Image #N]`), 읽기·로컬 테스트는 자동 통과시키는 안전한 `auto-edit` 승인 게이트, `/undo` · `/rewind`, 분기형 `.jsonl` 세션, 0토큰 셸 훅, 기본 드래그 복사까지 실전에 필요한 것만 담았습니다.
- **의도적으로 덜어낸 것:** 무거운 플러그인 런타임, 수만 토큰짜리 프롬프트 세금, Node.js/Python 의존성, 타사 도구 인증 파일 탈취는 넣지 않았습니다.

## 실측 수치 (By the Numbers)

Linux `x86_64` 기본 릴리즈 빌드(`cargo build --release --bin baekji`) 실측 기준입니다.

| 항목 | `baekji` | 비고 |
| :--- | :--- | :--- |
| **CLI 기동 시간** | **약 `4.2 ms`** | `baekji --version` 10회 중앙값 (`3.3–7.4 ms`) |
| **메모리 사용량 (RSS)** | **약 `7.2 MB`** | `/usr/bin/time -f "%MKB"` 실측 기준 |
| **바이너리 용량** | **`10.9 MB`** | 단일 Rust 바이너리 (`lto = "thin"`, `strip = "symbols"`) |
| **내장 도구 수** | **`4`개** | `read`, 인프로세스 `grep`, `bash`, `apply_patch` |
| **시스템 프롬프트 세금** | **`< 1,000` 토큰** | 고정 초경량 규칙 + 4개 간결 스키마 |
| **외부 런타임 의존성** | **`0`개** | Node.js, Python, 별도 `rg` 설치 불필요 |

## 빠른 시작

### 소스 빌드

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
```

`PATH`에 연결해 두면 어디서든 바로 실행할 수 있습니다. 짧은 명령어를 선호한다면 3글자 단축 `bkj`도 함께 연결해 보세요.

```bash
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/bkj   # 선택: 3글자 단축 실행
```

또는 셸 alias로 등록해도 됩니다.

```bash
alias bkj='baekji'
```

### 바로 실행하기

설정 파일 없이도 바로 켜집니다. 프로젝트 폴더에서 `baekji`를 실행한 뒤 `/connect`로 원하는 프로바이더를 연결하세요.

```bash
baekji            # 대화형 TUI 시작
baekji -c         # 현재 저장소의 최근 세션 이어서 실행
baekji -p "..."   # 비대화형 단일 실행 (`--mode json` 지원)
baekji doctor     # 설정·연결된 프로바이더·로컬 도구 상태 점검
```

## 프로바이더 연결

TUI에서 `/connect`를 실행하거나 표준 API 키 환경변수를 설정하면 바로 연결됩니다.

| 프로바이더 | 인증 방식 | 비고 |
| :--- | :--- | :--- |
| `openai-codex` | 공식 PKCE OAuth (`baekji login openai [--device-code]`) | ChatGPT Plus/Pro 공식 허용 PKCE 경로 (`~/.config/baekji/auth.json`, 권한 `0600`) |
| `openai` | `OPENAI_API_KEY` | OpenAI Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | Anthropic Messages API + 프롬프트 캐싱 |
| `openrouter` | `OPENROUTER_API_KEY` | OpenRouter 멀티모델 게이트웨이 |
| `opencode-go` | `OPENCODE_API_KEY` | OpenAI Chat Completions 와이어 |
| `vercel` | `AI_GATEWAY_API_KEY` | Vercel AI Gateway (Anthropic Messages 캐시 브레이크포인트) |
| `local` | `BAEKJI_LOCAL_BASE_URL` (기본 `http://127.0.0.1:8080/v1`) | llama.cpp, vLLM, Ollama 등 로컬 OpenAI 호환 서버 |

> `baekji`는 타사 도구(`~/.codex/`, `~/.claude/`, `~/.pi/`)의 인증 파일을 절대 읽거나 추출하지 않습니다. 공식 API 키와 허용된 PKCE OAuth만 사용합니다.

## 자주 쓰는 명령어 & 단축키

| 명령어 / 단축키 | 하는 일 |
| :--- | :--- |
| `/connect` | API 키 또는 공식 OpenAI PKCE OAuth 연결 |
| `/model` / `/model refresh` | 프로바이더·모델 전환 (`models.dev` 카탈로그 자동 갱신) |
| `Shift+Tab` / `/thinking` | 현재 모델이 지원하는 추론(thinking) 강도 순환 |
| `/mode` | 승인 모드 전환 (`suggest` · `auto-edit` · `full-auto`) |
| `@경로[:시작-끝]` | 워크스페이스 파일(또는 줄 범위) 안전 첨부 |
| `Alt+V` / `Ctrl+V` / `/paste-image` | 클립보드 이미지를 인라인 `[Image #N]` 토큰으로 첨부 |
| `/undo` / `/rewind` / `Esc Esc` | 직전 파일 변경 되돌리기 또는 대화+파일 동시 되감기 |
| `/fork` / `/tree` / `/resume` | `.jsonl` 세션 트리 분기 및 이어하기 |
| `/review [--claude]` | 현재 모델(또는 격리 `claude -p`)로 읽기전용 diff 리뷰 |
| `/hooks` | 활성 `pre_tool` / `post_edit` 셸 훅 확인 |
| `/theme dark\|light\|ansi` | 런타임 컬러 테마 전환 |
| `Ctrl+O` | 도구 실행 결과 접기/펼치기 |
| `/mouse` | 마우스 휠 스크롤 캡처와 기본 드래그 복사 전환 |
| `!<명령어>` | 로컬 셸 명령 인라인 실행 |

## 선택 설정 (`examples/`)

기본값만으로도 충분히 동작합니다. 멀티 프로바이더 라우팅, 타임아웃, 자동 포맷 훅을 커스터마이징하고 싶을 때만 [`examples/`](examples/) 템플릿을 `~/.config/baekji/`로 복사해 쓰면 됩니다.

- [`examples/harness.yaml`](examples/harness.yaml) — 타임아웃, 비동기 bash 기준 시간, 출력 슬라이서, 추론 강도 오버라이드
- [`examples/profiles.yaml`](examples/profiles.yaml) — 멀티 프로바이더 프로파일, 429 쿼터 폴백 체인, 피크 시간대 라우팅
- [`examples/hooks.yaml`](examples/hooks.yaml) — 0토큰 옵트인 `pre_tool` / `post_edit` 셸 훅 (저장소별 `.baekji/hooks.yaml`도 지원)

## 워크스페이스 구조

| 크레이트 | 역할 |
| :--- | :--- |
| `crates/baekji-protocol` | 메시지 프로토콜, 설정 스키마, 토큰/비용 원장, 분기형 `.jsonl` 세션 트리 |
| `crates/baekji-providers` | 3대 네이티브 와이어 클라이언트, PKCE 인증 저장소, 멀티 프로바이더 라우터 및 429 폴백 |
| `crates/baekji-tools` | 4툴(`read`, 인프로세스 `grep`, `bash`, 4-pass `apply_patch`), 시크릿·파괴적 명령 가드, 출력 슬라이서 |
| `crates/baekji-core` | 에이전트 루프, 15초 무폴링 비동기 bash, 승인 게이트, 턴 체크포인트, 셸 훅, 자동 컴팩션 |
| `crates/baekji` | CLI 진입점(`baekji`) 및 `ratatui` TUI |

## 개발 검증

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 라이선스

[MIT](LICENSE)
