# baekji (백지)

[![CI](https://github.com/10o0o/baekji/actions/workflows/ci.yml/badge.svg)](https://github.com/10o0o/baekji/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/baekji.svg)](https://crates.io/crates/baekji)
[![GitHub Release](https://img.shields.io/github/v/release/10o0o/baekji)](https://github.com/10o0o/baekji/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**[English](README.md)** · **한국어**

> **Simple is best.**
> 꼭 필요한 4개의 도구와 `< 1k` 프롬프트만 남긴 백지 같은 Rust 코딩 에이전트.

---

## 빠른 시작 (Quick Start)

### 1. 설치

**1줄 셸 설치 (macOS & Linux — 의존성 없음 · SHA-256 검증)**

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | sh
```

**Homebrew (macOS & Linux)**

```bash
brew install 10o0o/tap/baekji
```

**Cargo (`crates.io` / `cargo-binstall`)**

```bash
cargo install baekji          # crates.io 소스 빌드 설치
cargo binstall baekji         # 또는 프리빌드 바이너리 바로 받기
```

<details>
<summary>직접 다운로드, 소스 빌드, 또는 3글자 단축 명령어(bkj) 추가하기</summary>

`macos-arm64`, `macos-x86_64`, `linux-x86_64`, 정적 `linux-x86_64-musl` 아카이브와 `.sha256` 체크섬은 [GitHub Releases](https://github.com/10o0o/baekji/releases/latest)에서도 직접 받을 수 있습니다.

`install.sh`로 `bkj` 단축 심볼릭 링크까지 함께 설치하려면:

```bash
curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | BAEKJI_ALIAS_BKJ=1 sh
```

또는 셸 alias / 심볼릭 링크 수동 등록:

```bash
alias bkj='baekji'
# 또는: ln -sfn "$(command -v baekji)" ~/.local/bin/bkj
```

소스에서 직접 빌드:

```bash
git clone https://github.com/10o0o/baekji.git
cd baekji
cargo build --release --bin baekji
ln -sfn "$PWD/target/release/baekji" ~/.local/bin/baekji
```

</details>

### 2. 바로 실행하기

설정 파일 없이도 바로 켜집니다. 프로젝트 폴더에서 `baekji`를 실행한 뒤 `/connect`로 원하는 프로바이더를 연결하세요.

```bash
baekji            # 대화형 TUI 시작
baekji -c         # 현재 저장소의 최근 세션 이어서 실행
baekji -p "..."   # 비대화형 단일 실행 (`--mode json` 지원)
baekji doctor     # 설정·연결된 프로바이더·OS 샌드박스·로컬 도구 상태 점검
```

---

## 왜 `baekji`인가요?

**백지(白紙)** 는 아무것도 덧칠하지 않은 깨끗한 흰 종이를 뜻합니다.

요즘 코딩 에이전트들은 점점 무거워지고 있습니다. 길어지는 시스템 프롬프트, 서로 겹치는 수십 개의 도구, 복잡한 플러그인 레이어가 쌓이다 보면 어느새 모델이 코드보다 하네스 규칙을 읽는 데 더 많은 토큰과 시간을 쓰게 됩니다.

`baekji`는 반대 방향을 택했습니다. **Simple is best.**
좋은 하네스는 물감(모델)이 가장 잘 먹도록 깔아주는 얇고 깨끗한 종이여야 합니다. 켜자마자 바로 반응하고, 컨텍스트를 아끼고, 내가 쓰는 모델과 네이티브 프로토콜로 직접 통신한 뒤 조용히 뒤로 물러나는 도구입니다.

- **제대로 만든 4개의 도구:** `read`(중복 읽기 방지 + 심볼 아웃라인), 인프로세스 `grep`(`ripgrep`), 무상태 `bash`(즉시 `stdin` EOF · `&` 백그라운드 프로세스 보존 · 15초 무폴링 비동기 분리 · 통과한 테스트 출력 자동 압축), 4-pass 퍼지 `apply_patch`만 남겼습니다.
- **네이티브 와이어 직결:** 중간 래퍼 없이 OpenAI Responses(WebSocket + SSE 폴백 + Codex Lark Grammar), OpenAI Chat Completions(`reasoning_content` 보존), Anthropic Messages(프롬프트 캐시 브레이크포인트)와 직접 대화합니다.
- **터미널에서 바로 편한 TUI:** 네이티브 터미널 스크롤백과 드래그 복사가 항상 동시에 동작하는 하단 고정 인라인 TUI, 스트리밍 중에도 깨지지 않는 실시간 표 렌더링, 구조화된 `ask_user` 인터랙티브 질문 카드(TUI 전용), 클립보드 이미지 인라인 붙여넣기(`Alt+V` / `Ctrl+V` → `[Image #N]`), OS 샌드박스 기반 `auto-edit` 승인 게이트, `/undo` · `/rewind`, 분기형 `.jsonl` 세션, 0토큰 셸 훅까지 실전에 필요한 것만 담았습니다.
- **의도적으로 덜어낸 것:** 무거운 플러그인 런타임, 수만 토큰짜리 프롬프트 세금, Node.js/Python 의존성, 타사 도구 인증 파일 탈취는 넣지 않았습니다.

## 벤치마크

아래 모든 수치는 동일 Linux `x86_64` 호스트에서 격리된 `bwrap` + Docker 클린룸, 3중 치팅 봉쇄(에이전트 실행 중 GitHub·HuggingFace·벤치마크 도메인 차단), 100% 결정론적 테스트 오라클 기준으로 선별 없이 실측했으며, 공식 `harbor 0.32.0` (`3/3 PASS`, 정적 `musl` 바이너리 `100%` 판정 일치)로 실전 교차검증까지 마쳤습니다. 누적 `1,612`트라이얼 원시 트레이스, 기각된 기능 실험 기록, 제3자 재현용 공식 [Harbor 어댑터](https://github.com/10o0o/agent-harness-lab/blob/main/bench/harbor_baekji_agent.py)는 [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab)에 전수 공개되어 있습니다.

### 1. 기초 체급 & 최소 1턴 프롬프트 세금 (4대 하네스 실측)

`bench/run_footprint_bench.py` 실측 기준(`--version` 15회 중앙값, `/usr/bin/time -f "%M"` 콜드 최대 RSS, 빈 Git 저장소에서 `"Reply with ONLY OK. Do not run any tools."` 1턴 실제 입력 토큰):

![4대 하네스 기초 체급 및 1턴 프롬프트 세금 비교](docs/assets/footprint-prompt-tax.svg)

| 하네스 | 런타임 스택 | 콜드 기동 (중앙값 / p95) | 콜드 최대 RSS | 설치 크기 (주 바이너리) | 외부 런타임 / npm | 1턴 프롬프트 세금 (DeepSeek / GPT-6.2) |
| :--- | :--- | ---: | ---: | ---: | :--- | ---: |
| **`baekji`** (`0.0.1`) | Native Rust (ELF) | **`2.1 ms`** / `4.6 ms` | **`6.9 MB`** | **`10.9 MB`** (`10.9 MB`) | `0` / `0` | **`1,202`** / **`985`** tok (`1.00x`) |
| `opencode` (`v2.6.7`) | Bundled Bun/JS ELF | `48.9 ms` / `66.5 ms` | `84.5 MB` | `258.7 MB` (`258.7 MB`) | `0` / `0` | `5,459` tok (`4.54x`) / — |
| `codex-cli` (`0.180.0`) | Node 런처 + Rust/musl | `75.9 ms` / `92.5 ms` | `59.1 MB` | `416.2 MB` (`302.7 MB`) | `1` (Node) / `1` | — / `12,067` tok (`12.25x`) |
| `dsh` (`0.4.0-rc.2`) | Node.js + npm 트리 | `117.9 ms` / `135.2 ms` | `77.5 MB` | `738.8 MB` (`0.0 MB`) | `1` (Node) / `824` | `5,063` tok (`4.21x`) / — |

### 2. 모델별 자사 공식(1st-Party) 하네스 정면 비교

약한 대조군을 세우는 착시를 피하기 위해 각 모델의 제조사 공식 CLI 하네스(`GPT-6.2/6.3`은 순정 `Codex CLI`, `DeepSeek V4.1 Flash`는 공식 `@deepseek-ai/dsh`)와만 정면 비교했습니다.

![비용 대 해결률 파레토 효율 차트](docs/assets/pareto-efficiency.svg)

#### GPT-6.2 Sol `#medium` (`baekji` vs 순정 `Codex CLI 0.180.0`)

| 스위트 | 과제 (런) | `baekji` 통과 | `Codex CLI` 통과 | 피크 컨텍스트 격차 | 비용 격차 | 비고 |
| :--- | :---: | :---: | :---: | ---: | ---: | :--- |
| **고난도 변별 9과제** (`exp19`: Senior-SWE · TB-2.0 · FB) | `9` (`18`) | `5/9` (`55.6%`) | `5/9` (`55.6%`) | **`-42.2%`** | **`-36.1%`** | 공통 PASS 구간 비용 `-50.2%` |
| **풀스택 3계층 불변식 v2** (`exp22`) | `4` (`8`) | `4/4` (`100%`) | `4/4` (`100%`) | **`-53.7%`** | **`-28.6%`** | 총시간 `-7.0%`, 스텝 `-26.7%` |
| **Rust 타깃 검증** (`exp23`: FFI · `unsafe` · 라이프타임) | `3` (`6`) | `3/3` (`100%`) | `3/3` (`100%`) | **`-56.3%`** | **`-23.0%`** | 고정 오버헤드 `56배` 축소 |
| **L1 행동 마이크로** (`k=1`, 직렬) | `6` (`12`) | `6/6` (`100%`) | `6/6` (`100%`) | **`-86.5%`** | **`-62.2%`** | 총시간 `-26.7%` (`95.7s` vs `130.7s`) |
| **L3 3턴 세션 연속성** (`--session` vs `codex exec resume`) | `3`턴 (`6`) | `3/3` (`100%`) | `3/3` (`100%`) | **`-51.6%`** | **`-11.0%`** | 3턴 피크 `24.2k` vs `50.0k` (`$0.231` vs `$0.259`)* |
| **극한 3과제** (`turborepo` · `gitea` · `torch-pp`) | `3` (`6`) | `1/3` (`33.3%`) | `1/3` (`33.3%`) | **`-36.2%`** | **`-32.5%`** | 전 과제·서브테스트 일치 (`1/3`, `2/7`, `PASS`), `torch-pp` 비용 `-58.2%` |

*\*`codex exec resume`은 `turn.completed`에 세션 전체 누적 토큰을 출력하므로 최종 3턴 누계 기준으로 공정 비교했습니다.*

#### DeepSeek V4.1 Flash `#high` (`baekji` vs 공식 `@deepseek-ai/dsh 0.4.0-rc.2`)

| 스위트 | 범위 | `baekji` 통과 | 공식 `dsh` 통과 | McNemar `p` | 총시간 격차 | 피크 컨텍스트 격차 | 비용 격차 |
| :--- | :--- | :---: | :---: | :---: | ---: | ---: | ---: |
| **Senior SWE-bench Full-25** (`exp30`) | 무편집 `25/25` (`50`런) | `8/25` (`32.0%`) | `9/25` (`36.0%`) | `1.000` | **`-12.1%`** | **`-36.9%`** | `+3.8%` |
| **SWE-bench-Live Core-12** (`exp31a`) | 컷오프 이후 PR `12/12` (`24`런) | `4/12` (`33.3%`) | `5/12` (`41.7%`) | `1.000` | `+41.8%` | **`-2.3%`** | `+21.0%` |
| **Terminal-Bench 2.0 무편집 40** (`exp32`) | 무편집 `40/88` (`80`런, 7h 캡) | **`29/40` (`72.5%`)** | `29/40` (`72.5%`) | `1.000` | `+0.8%` | **`-8.7%`** | **`-4.0%`** |
| **무편집 Full-Split 통합** | **`77`과제 (`154` 봉쇄 런)** | **`41/77` (`53.2%`)** | **`43/77` (`55.8%`)** | **전부 `1.000`** | **`-3.4%`** | **`-25.9%`** | `+3.4%` |
| **L1 반복 신뢰성 (`k=3`)** (`exp31b`) | `6`시나리오 × 3 (`36`런) | **`18/18` (`pass^3 100%`)** | `13/18` (`5`건 HTTP 429 중단) | — | — | **`-59.1%`** | — |
| **L3 3턴 세션 연속성** (`exp29`) | `3`턴 (`6`런) | `3/3` (`100%`) | `3/3` (`100%`) | — | **`-31.3%`** | **`-35.5%`** | **`-37.0%`** |

**한계와 트레이드오프 공개:** 무편집 공개 과제 `77`건에서 `baekji`는 824개 npm 패키지로 구성된 DeepSeek 자사 공식 하네스(`dsh`)와 모든 스위트에서 통계적 동률(`p = 1.000`, `Terminal-Bench 2.0`은 `29/40` 완전 동률)을 유지하면서 평균 피크 컨텍스트 `-25.9%`, 총 실행 시간 `-3.4%`를 절감했습니다. `Senior SWE-bench`에서 `dsh`가 단독 통과한 `4`과제는 모두 `baekji`가 기본 `--max-steps 120` 상한에 도달한 케이스였으며(`105k` vs `dsh` `179k–217k`), 초대형 모노레포 심층 조사 시 `--max-steps` 조정 여지를 명확히 확인했습니다. `exp31b`에서 `dsh`의 실패 `5`건은 모두 `HTTP 429` 레이트리밋 조기 중단(`1`스텝 `4`건, `3`스텝 `1`건)이었으며 `baekji`는 내장 지수 백오프 재시도로 `18/18` 전부 복구했습니다.

이 실측 결과는 UC Berkeley의 *HarnessTax* (`arXiv:2612.05657`) 분석 — 무거운 프롬프트·도구 레이어와 다중 에이전트 조율이 해결률 향상 없이 `2–5배`의 고정 비용만 누적시킨다 — 과 일치합니다. 원시 트레이스, 기각된 실험(`ShadowVerifier`, 15초 미만 조기 비동기 분리, 자동 `/plan`, 로컬 `codemode`), 공식 Harbor 재현 스크립트 전체는 [10o0o/agent-harness-lab](https://github.com/10o0o/agent-harness-lab)에서 확인할 수 있습니다.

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
| `/permissions [allow\|ask\|deny\|remove\|reset]` | OS 샌드박스 및 `permissions.yaml` 규칙 조회·편집 (`--local` 저장소별 적용) |
| `/theme dark\|light\|ansi` | 런타임 컬러 테마 전환 (에이전트 스트리밍 중에도 즉시 실행) |
| `Ctrl+O` | 도구 실행 결과 접기/펼치기 |
| `!<명령어>` | 로컬 셸 명령 인라인 실행 |

## 선택 설정 (`examples/`)

기본값만으로도 충분히 동작합니다. 멀티 프로바이더 라우팅, 타임아웃, 자동 포맷 훅을 커스터마이징하고 싶을 때만 [`examples/`](examples/) 템플릿을 `~/.config/baekji/`로 복사해 쓰면 됩니다.

- [`examples/harness.yaml`](examples/harness.yaml) — 타임아웃, 비동기 bash 기준 시간, 출력 슬라이서, 추론 강도 오버라이드
- [`examples/profiles.yaml`](examples/profiles.yaml) — 멀티 프로바이더 프로파일, 429 쿼터 폴백 체인, 피크 시간대 라우팅
- [`examples/hooks.yaml`](examples/hooks.yaml) — 0토큰 옵트인 `pre_tool` / `post_edit` 셸 훅 (저장소별 `.baekji/hooks.yaml`도 지원)
- [`examples/permissions.yaml`](examples/permissions.yaml) — 선언적 `allow` / `ask` / `deny` 명령 접두사 규칙 (승인 카드에서 `[a]`를 누르면 자동 저장)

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

이슈 및 PR은 한국어·영어 모두 환영합니다.

## 라이선스

[MIT](LICENSE)
