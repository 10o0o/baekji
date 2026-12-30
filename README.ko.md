# baekji (백지)

> **Start with a blank sheet (`baekji`). Four tools, zero bloat.**

[English README](README.md)

**`baekji` (백지)** 는 불필요한 프롬프트 세금과 플러그인 팽창을 덜어내고 핵심 코어만 남긴 **초경량 멀티-프로바이더 Rust 코딩 에이전트**입니다. 모델(물감)을 방해하지 않는 얇고 깨끗한 백지처럼, 컨텍스트와 대기 시간을 온전히 코드 작업에만 쓰도록 설계했습니다.

## 실측 수치 (By the Numbers)

Linux `x86_64` 기본 릴리즈 빌드(`cargo build --release --bin baekji`) 실측 기준:

| 항목 | `baekji` | 비고 |
| :--- | :--- | :--- |
| **CLI 기동 시간** | **약 `4.2 ms`** | `baekji --version` 10회 중앙값 (`3.3–7.4 ms`) |
| **메모리 사용량 (RSS)** | **약 `7.2 MB`** | `/usr/bin/time -f "%MKB"` 실측 기준 |
| **바이너리 용량** | **`10.9 MB`** | 단일 Rust 바이너리 (`lto = "thin"`, `strip = "symbols"`) |
| **내장 도구 수** | **`4`개** | `read`, 인프로세스 `grep`, `bash`, `apply_patch` |
| **시스템 프롬프트 세금** | **`< 1,000` 토큰** | 고정 초경량 규칙 + 4개 간결 스키마 |
| **외부 런타임 의존성** | **`0`개** | Node.js, Python, 별도 `rg` 설치 불필요 |

## 핵심 특징

- **단일 4툴 코어:** `read`(중복 읽기 가드 + 심볼 아웃라인), 인프로세스 `grep`(`ripgrep`), 무상태 `bash`(0ms `stdin` EOF · `&` 데몬 보존 · 15초 무폴링 비동기 분리 · Pass-Quiet 테스트 출력 압축), 4-pass 퍼지 `apply_patch`.
- **초경량 런타임:** `<1k` 토큰 시스템 프롬프트, `10.9 MB` 단일 Rust 바이너리, 약 `4.2 ms` 기동, 외부 런타임 의존성 0.
- **3대 네이티브 와이어 직결:**
  - OpenAI Responses API (`previous_response_id` WebSocket + SSE 폴백 + Codex용 Lark Grammar)
  - OpenAI Chat Completions (DeepSeek `reasoning_content` 보존 · OpenRouter · OpenCode Go · 로컬 OpenAI 호환 서버)
  - Anthropic Messages API (`ephemeral` 프롬프트 캐시 브레이크포인트 · Anthropic · Vercel AI Gateway)
- **실전 터미널용 `ratatui` TUI:**
  - 스트리밍 Markdown 실시간 열 정렬 표 미리보기 & 터미널 폭 반응형 줄바꿈
  - `/connect` 프로바이더 연결 및 자동 갱신 `/model` + 모델별 지원 추론 강도(`Shift+Tab`) 선택
  - 인라인 `[Image #N]` 멀티모달 이미지 붙여넣기(`Alt+V` / `Ctrl+V` / 드래그앤드롭, WSL2 Windows 클립보드 지원)
  - 기본 안전 승인 게이트(`auto-edit`: 읽기·로컬 테스트/빌드 자동 허용, 파괴적 명령 및 `.env`·인증 파일 엄격 차단)
  - 턴별 바이트 스냅샷 `/undo`, 대화+파일 통합 `/rewind`(`Esc` 두 번), 분기형 `.jsonl` 세션(`/fork`, `/tree`, `/resume`, `baekji -c`)
  - 0토큰 옵트인 셸 훅(`~/.config/baekji/hooks.yaml`, `<repo>/.baekji/hooks.yaml`)
  - 기본 네이티브 터미널 드래그 복사 지원(`/mouse`로 휠 스크롤 캡처 전환)

## 빠른 시작

### 소스 빌드 및 설치

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
```

`PATH`에 연결 (선택적 3글자 단축 명령 `bkj` 함께 연결 가능):

```bash
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/bkj   # 선택: 3글자 단축 실행
```

또는 셸 alias로 등록:

```bash
alias bkj='baekji'
```

### 실행

```bash
baekji            # 대화형 TUI 시작 (`/connect`로 프로바이더 연결)
baekji -c         # 현재 저장소의 최근 세션 이어서 실행
baekji -p "..."   # 비대화형 단일 실행 (`--mode json` 지원)
baekji doctor     # 설정·연결된 프로바이더·로컬 도구 상태 점검
```

## 프로바이더 연결

TUI 안에서 `/connect`를 입력하거나 표준 API 키 환경변수를 설정하면 즉시 사용할 수 있습니다.

| 프로바이더 | 인증 방식 | 비고 |
| :--- | :--- | :--- |
| `openai-codex` | 공식 PKCE OAuth (`baekji login openai [--device-code]`) | ChatGPT Plus/Pro 공식 허용 PKCE 경로 (`~/.config/baekji/auth.json` `0600` 저장) |
| `openai` | `OPENAI_API_KEY` | OpenAI Responses API |
| `anthropic` | `ANTHROPIC_API_KEY` | Anthropic Messages API + 프롬프트 캐싱 |
| `openrouter` | `OPENROUTER_API_KEY` | OpenRouter 멀티모델 게이트웨이 |
| `opencode-go` | `OPENCODE_API_KEY` | OpenAI Chat Completions 와이어 |
| `vercel` | `AI_GATEWAY_API_KEY` | Vercel AI Gateway (Anthropic Messages 캐시 브레이크포인트) |
| `local` | `BAEKJI_LOCAL_BASE_URL` (기본 `http://127.0.0.1:8080/v1`) | llama.cpp, vLLM, Ollama 등 로컬 OpenAI 호환 서버 |

> `baekji`는 타사 도구(`~/.codex/`, `~/.claude/`, `~/.pi/`)의 토큰 파일을 절대 읽거나 추출하지 않으며, 공식 API 키와 허용된 PKCE OAuth 경로만 사용합니다.

## 주요 명령어 & 단축키

| 명령어 / 단축키 | 동작 |
| :--- | :--- |
| `/connect` | API 키 또는 공식 OpenAI PKCE OAuth 연결 |
| `/model` / `/model refresh` | 프로바이더·모델 전환 (`models.dev` 카탈로그 자동 갱신) |
| `Shift+Tab` / `/thinking` | 현재 모델이 지원하는 추론(thinking) 강도 순환 |
| `/mode` | 승인 모드 전환 (`suggest` · `auto-edit` · `full-auto`) |
| `@경로[:시작-끝]` | 워크스페이스 파일(또는 줄 범위) 안전 첨부 |
| `Alt+V` / `Ctrl+V` / `/paste-image` | 클립보드 이미지를 인라인 `[Image #N]` 토큰으로 첨부 |
| `/undo` / `/rewind` / `Esc Esc` | 직전 파일 변경 되돌리기 또는 대화+파일 동시 되감기 |
| `/fork` / `/tree` / `/resume` | `.jsonl` 세션 트리 분기 및 이어하기 |
| `/review [--claude]` | 현재 모델(또는 격리 `claude -p`) 기반 읽기전용 diff 리뷰 |
| `/hooks` | 활성 `pre_tool` / `post_edit` 셸 훅 확인 |
| `/theme dark\|light\|ansi` | 런타임 컬러 테마 전환 |
| `Ctrl+O` | 도구 실행 결과 접기/펼치기 |
| `/mouse` | 마우스 휠 캡처와 기본 드래그 복사 모드 전환 |
| `!<명령어>` | 로컬 셸 명령 인라인 실행 |

## 선택 설정 (`examples/`)

별도 설정 파일 없이도 즉시 실행됩니다. 기본값을 커스터마이징하려면 [`examples/`](examples/) 템플릿을 `~/.config/baekji/`로 복사해 사용하세요.

- [`examples/harness.yaml`](examples/harness.yaml) — 타임아웃, 비동기 bash 임계값, 출력 슬라이서, 추론 강도 오버라이드
- [`examples/profiles.yaml`](examples/profiles.yaml) — 멀티 프로바이더 프로파일, 429 쿼터 폴백 체인, 피크 시간대 라우팅
- [`examples/hooks.yaml`](examples/hooks.yaml) — 0토큰 옵트인 `pre_tool` / `post_edit` 셸 훅

## 워크스페이스 구조

| 크레이트 | 역할 |
| :--- | :--- |
| `crates/baekji-protocol` | 메시지 프로토콜, 설정 스키마, 토큰/비용 원장, 분기형 JSONL 세션 트리 |
| `crates/baekji-providers` | 3대 네이티브 와이어 클라이언트, PKCE 인증 저장소, 멀티 프로바이더 라우터 및 429 폴백 |
| `crates/baekji-tools` | 4툴(`read`, 인프로세스 `grep`, `bash`, 4-pass `apply_patch`), 시크릿·파괴적 명령 가드, 출력 슬라이서 |
| `crates/baekji-core` | 에이전트 코어 루프, 15초 무폴링 비동기 bash, 승인 게이트, 턴 체크포인트, 셸 훅, 자동 컴팩션 |
| `crates/baekji` | CLI 진입점(`baekji`) 및 `ratatui` TUI |

## 개발 검증

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 라이선스

[MIT](LICENSE)
